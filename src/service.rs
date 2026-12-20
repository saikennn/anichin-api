use crate::{env, number, provider::Provider, Error, Job};
use redis::AsyncCommands;
use serde_json::{json, Value};
use std::hash::{BuildHasher, RandomState};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, time::timeout};

type Entries = HashMap<String, (Instant, Value)>;

pub struct Service {
    pub source: Arc<dyn Provider>,
    gates: Semaphore,
    shards: [tokio::sync::Mutex<()>; 128],
    hasher: RandomState,
    cache: Option<Mutex<Entries>>,
    redis: Option<redis::Client>,
    rates: Mutex<HashMap<IpAddr, (Instant, u64)>>,
    limit: u64,
    requests: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    failures: AtomicU64,
    upstream: AtomicU64,
}

impl Service {
    pub fn new(source: Arc<dyn Provider>) -> Self {
        let enabled = env("CACHE_ENABLED", "true") == "true";
        let limit = if env("RATE_LIMIT_ENABLED", "true") == "true" {
            number("RATE_PER_MINUTE", 60)
        } else {
            0
        };
        let redis_url = std::env::var("REDIS_URL").ok();
        Self::configured(source, enabled, redis_url, limit)
    }

    pub(crate) fn configured(
        source: Arc<dyn Provider>,
        enabled: bool,
        redis_url: Option<String>,
        limit: u64,
    ) -> Self {
        Self {
            source,
            shards: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            hasher: RandomState::new(),
            gates: Semaphore::new(number("MAX_CONCURRENCY", 4) as usize),
            cache: enabled.then(Mutex::default),
            redis: redis_url
                .filter(|s| enabled && !s.is_empty())
                .map(|s| redis::Client::open(s).expect("invalid Redis configuration")),
            rates: Mutex::default(),
            limit,
            requests: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            upstream: AtomicU64::new(0),
        }
    }

    pub fn record(&self, status: u16) {
        self.requests.fetch_add(1, Relaxed);
        if status == 500 {
            self.failures.fetch_add(1, Relaxed);
        }
        if matches!(status, 502 | 504) {
            self.upstream.fetch_add(1, Relaxed);
        }
    }

    pub fn metrics(&self) -> Value {
        json!({"requests":self.requests.load(Relaxed),"hits":self.hits.load(Relaxed),
            "misses":self.misses.load(Relaxed),"internal_errors":self.failures.load(Relaxed),
            "provider_errors":self.upstream.load(Relaxed)})
    }

    pub fn allow(&self, ip: IpAddr) -> bool {
        if self.limit == 0 {
            return true;
        }
        let mut rates = self.rates.lock().unwrap();
        if rates.len() >= 10000 {
            rates.retain(|_, (t, _)| t.elapsed().as_secs() < 60);
            if rates.len() >= 10000 && !rates.contains_key(&ip) {
                return false;
            }
        }
        let slot = rates.entry(ip).or_insert((Instant::now(), 0));
        if slot.0.elapsed().as_secs() >= 60 {
            *slot = (Instant::now(), 0);
        }
        slot.1 += 1;
        slot.1 <= self.limit
    }

    async fn lookup(&self, key: &str, shared: bool) -> Option<Value> {
        if let Some((_, v)) = self
            .cache
            .as_ref()?
            .lock()
            .unwrap()
            .get(key)
            .filter(|(t, _)| *t > Instant::now())
        {
            return Some(v.clone());
        }
        if !shared {
            return None;
        }
        let client = self.redis.as_ref()?;
        timeout(Duration::from_millis(80), async {
            let mut conn = client.get_multiplexed_async_connection().await.ok()?;
            let data: String = conn.get(key).await.ok()?;
            serde_json::from_str(&data).ok()
        })
        .await
        .ok()
        .flatten()
    }

    async fn save(&self, job: &Job, key: String, data: &Value) {
        let Some(memory) = &self.cache else { return };
        let default = match job.kind {
            "home" => 300,
            "detail" => 3600,
            "episode" => 1800,
            "genres" => 86400,
            _ => 600,
        };
        let ttl = number(&format!("TTL_{}", job.kind.to_uppercase()), default).min(604800);
        let raw = data.to_string();
        if raw.len() > 262144 {
            return;
        }
        {
            let mut map = memory.lock().unwrap();
            if map.len() >= 256 {
                map.retain(|_, (t, _)| *t > Instant::now());
            }
            if map.len() >= 256 {
                let first = map.keys().next().unwrap().clone();
                map.remove(&first);
            }
            map.insert(
                key.clone(),
                (Instant::now() + Duration::from_secs(ttl), data.clone()),
            );
        }
        if let Some(client) = &self.redis {
            let result = timeout(Duration::from_millis(80), async {
                let mut conn = client.get_multiplexed_async_connection().await?;
                conn.set_ex::<_, _, ()>(key, raw, ttl).await
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!("Redis write failed");
            }
        }
    }

    pub async fn run(&self, job: Job) -> Result<(Value, bool), Error> {
        let key = job.key(self.source.name());
        if let Some(data) = self.lookup(&key, false).await {
            self.hits.fetch_add(1, Relaxed);
            return Ok((data, true));
        }

        // Serialize cold requests for the same key without an unbounded lock map.
        let _guard = if self.cache.is_some() {
            let slot = self.hasher.hash_one(&key) as usize % self.shards.len();
            let guard = timeout(Duration::from_secs(2), self.shards[slot].lock())
                .await
                .map_err(|_| Error::Busy)?;
            if let Some(data) = self.lookup(&key, true).await {
                self.hits.fetch_add(1, Relaxed);
                return Ok((data, true));
            }
            Some(guard)
        } else {
            None
        };
        let _permit = timeout(Duration::from_secs(2), self.gates.acquire())
            .await
            .map_err(|_| Error::Busy)?
            .map_err(|_| Error::Busy)?;
        self.misses.fetch_add(1, Relaxed);
        let data = timeout(
            Duration::from_secs(number("REQUEST_TIMEOUT_SECONDS", 10)),
            self.source.fetch(&job),
        )
        .await
        .map_err(|_| Error::Timeout)??;
        self.save(&job, key, &data).await;
        Ok((data, false))
    }
}
