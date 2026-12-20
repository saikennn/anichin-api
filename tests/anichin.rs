use donghuaku::Job;
use donghuaku::parser::parse;
use reqwest::Url;

#[test]
fn release_links_and_series_are_distinct() {
    let base = Url::parse("https://example.invalid/").unwrap();
    let mut job = Job {
        kind: "home",
        id: String::new(),
        page: 1,
    };
    let html = r#"<article class="bs">
        <a href="/awan-episode-172-subtitle-indonesia/" title="Awan Episode 172 Subtitle Indonesia">
        <div class="tt"><h2>Awan Episode 172 Subtitle Indonesia</h2>Awan</div></a>
        </article><div class="hpage"><a class="r" href="/page/2/">Next</a></div>"#;
    let page = parse(html, &job, &base).unwrap();
    let item = &page["items"][0];
    assert_eq!(item["title"], "Awan");
    assert_eq!(item["slug"], "awan");
    assert_eq!(item["episode_slug"], "awan-episode-172-subtitle-indonesia");
    assert_eq!(item["subtitle_label"], "id");
    assert_eq!(page["pagination"]["has_next_page"], true);
    job.kind = "detail";
    job.id = "awan".into();
    assert_eq!(job.path(), "/awan/");
    job.kind = "episode";
    job.id = item["episode_slug"].as_str().unwrap().into();
    let html = r#"<h1>Awan Episode 172 Subtitle Indonesia</h1>
        <span class="year"><a href="/author/admin/">Uploader</a></span>
        <h2 itemprop="partOfSeries">Awan</h2>"#;
    let episode = parse(html, &job, &base).unwrap();
    assert_eq!(episode["donghua_title"], "Awan");
    assert_eq!(episode["number"], 172);
    assert_eq!(episode["subtitle_label"], "id");
}
