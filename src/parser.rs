use crate::{valid, Error, Job};
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use serde_json::{json, Value};
use std::collections::HashSet;

fn select(s: &str) -> Selector {
    Selector::parse(s).unwrap()
}

fn clean(el: ElementRef<'_>) -> String {
    el.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn field(el: ElementRef<'_>, s: &str) -> Option<String> {
    el.select(&select(s)).map(clean).find(|v| !v.is_empty())
}

fn link(el: ElementRef<'_>, base: &Url) -> Option<String> {
    let u = base.join(el.attr("href")?).ok()?;
    if u.origin() != base.origin() {
        return None;
    }
    let id = u.path().trim_end_matches('/').rsplit('/').next()?;
    valid(id).then(|| id.to_owned())
}

fn poster(el: ElementRef<'_>, base: &Url) -> Option<String> {
    let img = el.select(&select("img")).next()?;
    let u = base
        .join(img.attr("data-src").or_else(|| img.attr("src"))?)
        .ok()?;
    (u.scheme() == "https" && u.username().is_empty() && u.password().is_none())
        .then(|| u.to_string())
}

fn number(title: &str) -> Option<u32> {
    let lower = title.to_lowercase();
    let tail = lower.rsplit_once("episode").map(|p| p.1).unwrap_or(&lower);
    tail.trim_start_matches([' ', '-', ':', '#'])
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

pub fn parse(html: &str, job: &Job, base: &Url) -> Result<Value, Error> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    if doc
        .select(&select("form#loginform, form#challenge-form, .error404"))
        .next()
        .is_some()
    {
        return Err(Error::Parse);
    }
    let mut seen = HashSet::new();
    match job.kind {
        "home" | "search" | "genre" => {
            let mut items = Vec::new();
            for card in doc.select(&select(".bs, .listupd article, .donghua-card")) {
                let Some(a) = card.select(&select("a[href]")).next() else {
                    continue;
                };
                let Some(slug) = link(a, base) else { continue };
                let Some(title) = field(card, ".tt, .title, h2, h3")
                    .or_else(|| a.attr("title").map(str::to_owned))
                else {
                    continue;
                };
                let label = a.attr("title").unwrap_or(&title);
                let episode = slug.split_once("-episode-").filter(|(series, suffix)| {
                    valid(series) && suffix.starts_with(|c: char| c.is_ascii_digit())
                });
                let episode_slug = episode.map(|_| slug.as_str());
                let slug = episode.map_or(slug.as_str(), |(series, _)| series);
                let display = field(card, ".tt h2").unwrap_or_else(|| title.clone());
                let title = display
                    .split_once(" Episode ")
                    .map_or(display.as_str(), |p| p.0);
                if seen.insert(slug.to_string()) {
                    items.push(json!({"title":title,"slug":slug,"poster":poster(card,base),
                        "type":field(card,".typez,.type"),"status":field(card,".status"),
                        "episode_slug":episode_slug,"subtitle_label":subtitle_label(label),
                        "latest_episode":field(card,".epx,.episode")}));
                }
            }
            if items.is_empty()
                && doc
                    .select(&select(".no-results, .notfound, .noresult"))
                    .next()
                    .is_none()
            {
                return Err(Error::Parse);
            }
            let next = doc
                .select(&select("a.next, a[rel=next], .hpage .r a, .hpage a.r"))
                .any(|a| link(a, base).is_some());
            Ok(json!({"items":items,"pagination":{"current_page":job.page,"has_next_page":next}}))
        }
        "genres" => {
            let items: Vec<_> = doc
                .select(&select("a[href*='/genres/'],a[href*='/genre/']"))
                .filter_map(|a| Some((link(a, base)?, clean(a))))
                .filter(|(s, _)| seen.insert(s.clone()))
                .map(|(slug, name)| json!({"slug":slug,"name":name}))
                .collect();
            if items.is_empty() {
                return Err(Error::Parse);
            }
            Ok(json!({"items":items}))
        }
        "episode" => {
            let title = field(root, "h1").ok_or(Error::Parse)?;
            if number(&title).is_none()
                && doc
                    .select(&select(".series-title, .prevnext, .all a"))
                    .next()
                    .is_none()
            {
                return Err(Error::Parse);
            }
            let nav = |s: &str| root.select(&select(s)).find_map(|a| link(a, base));
            Ok(
                json!({"title":title,"number":number(&title),"donghua_title":field(root,"h2[itemprop=partOfSeries],.series-title").or_else(|| field(root,".year a:not([href*=author]),.all a")),
                "previous_episode":nav("a[rel=prev],.prevnext .prev a,a.prev"),
                "next_episode":nav("a[rel=next],.prevnext .next a,a.next"),
                "subtitle_label":subtitle_label(&title),
                "source_url":base.join(&job.path()).map_err(|_| Error::Parse)?.as_str()}),
            )
        }
        _ => {
            let title = field(root, "h1").ok_or(Error::Parse)?;
            if doc
                .select(&select(
                    ".eplister, #episode_related, .episodes, .spe, .genxed, .synopsis",
                ))
                .next()
                .is_none()
            {
                return Err(Error::Parse);
            }
            let mut episodes = Vec::new();
            for a in doc.select(&select(
                ".eplister a[href],#episode_related a[href],.episodes a[href]",
            )) {
                let Some(slug) = link(a, base) else { continue };
                if !seen.insert(slug.clone()) {
                    continue;
                }
                let name = field(a, ".epl-title,.episode-title").unwrap_or_else(|| clean(a));
                let n = field(a, ".epl-num")
                    .and_then(|s| number(&s))
                    .or_else(|| number(&name))
                    .or_else(|| number(&slug));
                episodes.push(json!({"title":name,"slug":slug,"number":n,"subtitle_label":subtitle_label(&name)}));
            }
            episodes.sort_by_key(|e| e["number"].as_u64().unwrap_or(u64::MAX));
            if job.kind == "episodes" {
                return Ok(json!({"donghua_slug":job.id,"episodes":episodes}));
            }
            let genres: Vec<_> = root
                .select(&select(".genxed a,.genres a"))
                .map(clean)
                .collect();
            let info = |name: &str| {
                root.select(&select(".spe span")).map(clean).find_map(|s| {
                    let (k, v) = s.split_once(':')?;
                    (k.trim().eq_ignore_ascii_case(name)).then(|| v.trim().to_string())
                })
            };
            let year = field(root, ".release-year")
                .or_else(|| info("Released"))
                .and_then(|s| {
                    s.split(|c: char| !c.is_ascii_digit())
                        .find(|p| p.len() == 4)?
                        .parse::<u16>()
                        .ok()
                });
            Ok(
                json!({"title":title,"alternative_title":field(root,".alter,.alternative"),
                "poster":root.select(&select(".thumb")).next().and_then(|e|poster(e,base)),
                "synopsis":field(root,".entry-content,.synopsis"),"genres":genres,
                "status":info("Status").or_else(|| field(root,".status")),
                "type":info("Type").or_else(|| field(root,".type")),"release_year":year,"episodes":episodes}),
            )
        }
    }
}

fn subtitle_label(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let matched = words.contains(&"subindo")
        || words.windows(2).any(|pair| {
            matches!(pair[0], "sub" | "subtitle") && matches!(pair[1], "indo" | "indonesia")
        });
    matched.then_some("id")
}

#[test]
fn subtitle_requires_explicit_label() {
    assert_eq!(subtitle_label("Episode 10 Subtitle Indonesia"), Some("id"));
    assert_eq!(subtitle_label("Episode 7 [SUB-INDO]"), Some("id"));
    assert_eq!(subtitle_label("Episode 2 SubIndo"), Some("id"));
    assert_eq!(subtitle_label("Episode 1 Dub Indonesia"), None);
    assert_eq!(subtitle_label("Episode 3"), None);
}
