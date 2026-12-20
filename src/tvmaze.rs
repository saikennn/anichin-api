use crate::{provider::Provider, Error, Job};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const SHOWS: [(u64, &str); 4] = [
    (54894, "Perfect World"),
    (69679, "Soul Land 2"),
    (52178, "Swallowed Star"),
    (28359, "Battle Through the Heavens"),
];

pub struct Tvmaze {
    client: Client,
    catalog: Mutex<Option<(Instant, Vec<Value>)>>,
}

impl Tvmaze {
    pub fn new() -> Self {
        Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("DonghuaKu/0.6")
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(6))
                .build()
                .unwrap(),
            catalog: Mutex::new(None),
        }
    }

    async fn show(&self, id: u64, alias: &str) -> Result<Value, Error> {
        let url = format!("https://api.tvmaze.com/shows/{id}?embed=episodes");
        let mut response = self.client.get(url).send().await.map_err(|e| {
            if e.is_timeout() {
                Error::Timeout
            } else {
                Error::Upstream
            }
        })?;
        match response.status().as_u16() {
            200 => (),
            429 => return Err(Error::Busy),
            _ => return Err(Error::Upstream),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Upstream)? {
            if bytes.len() + chunk.len() > 4_000_000 {
                return Err(Error::Upstream);
            }
            bytes.extend_from_slice(&chunk);
        }
        let raw: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Parse)?;
        normalize(&raw, id, alias)
    }
}

fn normalize(raw: &Value, id: u64, alias: &str) -> Result<Value, Error> {
    if raw["id"] != id || raw["type"] != "Animation" {
        return Err(Error::Parse);
    }
    let title = raw["name"].as_str().ok_or(Error::Parse)?;
    let list = raw["_embedded"]["episodes"]
        .as_array()
        .ok_or(Error::Parse)?;
    let mut seen = BTreeSet::new();
    let mut episodes = Vec::new();
    for item in list {
        let eid = item["id"].as_u64().ok_or(Error::Parse)?;
        if seen.insert(eid) {
            episodes.push(json!({
                "slug":format!("tv-{id}-{eid}"), "number":item["number"].as_u64(),
                "season":item["season"].as_u64(), "title":item["name"].as_str().unwrap_or("Episode"),
                "source_url":format!("https://www.tvmaze.com/episodes/{eid}")
            }));
        }
    }
    episodes.sort_by_key(|e| (e["season"].as_u64(), e["number"].as_u64()));
    let summary = raw["summary"].as_str().map(|html| {
        scraper::Html::parse_fragment(html)
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join(" ")
    });
    let year = raw["premiered"]
        .as_str()
        .and_then(|s| s.get(..4)?.parse::<u16>().ok());
    Ok(json!({
        "title":title, "alternative_title":alias, "slug":format!("tv-{id}"),
        "poster":raw["image"]["medium"].as_str().filter(|s| s.starts_with("https://")),
        "type":"Donghua", "status":raw["status"], "synopsis":summary,
        "genres":raw["genres"].as_array().ok_or(Error::Parse)?, "release_year":year,
        "episodes":episodes, "source_url":format!("https://www.tvmaze.com/shows/{id}")
    }))
}

fn genre_slug(name: &str) -> String {
    name.to_ascii_lowercase().replace(' ', "-")
}

fn lookup(shows: &[Value], job: &Job) -> Result<Value, Error> {
    let mut cards = Vec::new();
    let mut genres = BTreeSet::new();
    let query = job.id.to_lowercase();
    for show in shows {
        let eps = show["episodes"].as_array().ok_or(Error::Parse)?;
        if show["slug"] == job.id {
            match job.kind {
                "detail" => return Ok(show.clone()),
                "episodes" => return Ok(json!({"donghua_slug":job.id,"episodes":eps})),
                _ => (),
            }
        }
        if job.kind == "episode" {
            if let Some(i) = eps.iter().position(|e| e["slug"] == job.id) {
                let mut ep = eps[i].clone();
                ep["donghua_title"] = show["title"].clone();
                ep["previous_episode"] = i
                    .checked_sub(1)
                    .map_or(Value::Null, |j| eps[j]["slug"].clone());
                ep["next_episode"] = eps.get(i + 1).map_or(Value::Null, |e| e["slug"].clone());
                return Ok(ep);
            }
        }
        let names = show["genres"].as_array().ok_or(Error::Parse)?;
        let mut matches = false;
        for name in names.iter().filter_map(Value::as_str) {
            let slug = genre_slug(name);
            matches |= slug == query;
            genres.insert((slug, name));
        }
        if job.kind == "genre" && !matches {
            continue;
        }
        if job.kind == "search"
            && !["title", "alternative_title"].iter().any(|k| {
                show[*k]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query)
            })
        {
            continue;
        }
        cards.push(json!({
            "title":show["title"],"slug":show["slug"],"poster":show["poster"],
            "type":show["type"],"status":show["status"],"source_url":show["source_url"],
            "latest_episode":eps.last().map(|ep| &ep["title"])
        }));
    }
    match job.kind {
        "genres" => {
            let items: Vec<_> = genres
                .into_iter()
                .map(|(slug, name)| json!({"slug":slug,"name":name}))
                .collect();
            Ok(json!({"items":items}))
        }
        "genre" if cards.is_empty() => Err(Error::Missing),
        "home" | "search" | "genre" => {
            let start = (job.page as usize - 1) * 2;
            let next = cards.len() > start + 2;
            let items: Vec<_> = cards.into_iter().skip(start).take(2).collect();
            Ok(json!({"items":items,"pagination":{"current_page":job.page,"has_next_page":next}}))
        }
        _ => Err(Error::Missing),
    }
}

#[async_trait::async_trait]
impl Provider for Tvmaze {
    fn name(&self) -> &'static str {
        "tvmaze"
    }

    async fn fetch(&self, job: &Job) -> Result<Value, Error> {
        let mut catalog = self.catalog.lock().await;
        if let Some((time, shows)) = catalog.as_ref() {
            if time.elapsed() < Duration::from_secs(600) {
                return lookup(shows, job);
            }
        }
        let mut shows = Vec::new();
        for (id, alias) in SHOWS {
            match self.show(id, alias).await {
                Ok(show) => shows.push(show),
                Err(Error::Busy) => return Err(Error::Busy),
                Err(err) => tracing::warn!(id, ?err, "TVmaze show unavailable"),
            }
        }
        if shows.is_empty() {
            return Err(Error::Upstream);
        }
        let result = lookup(&shows, job);
        *catalog = Some((Instant::now(), shows));
        result
    }
}
