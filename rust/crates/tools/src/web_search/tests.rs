use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn fixture_server(
    responses: Vec<(&'static str, u16, &'static str)>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind private search fixture");
    let address = listener.local_addr().expect("fixture address");
    let task = tokio::spawn(async move {
        for _ in 0..responses.len() {
            let (mut socket, _) = listener.accept().await.expect("accept search request");
            let mut request = [0_u8; 4096];
            let size = socket
                .read(&mut request)
                .await
                .expect("read search request");
            let request = String::from_utf8_lossy(&request[..size]);
            let (_, status, body) = responses
                .iter()
                .find(|(path, _, _)| request.contains(path))
                .copied()
                .expect("fixture route");
            let reason = if status == 200 {
                "OK"
            } else {
                "Service Unavailable"
            };
            let response = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                reason,
                body.len(),
                body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write search fixture response");
        }
    });
    (format!("http://{address}"), task)
}

async fn language_fixture_server() -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind language fixture");
    let address = listener.local_addr().expect("fixture address");
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for body in [
            r#"{"results":[]}"#,
            r#"{"AbstractText":"","RelatedTopics":[]}"#,
            r#"{"query":{"search":[{"title":"Rust language","snippet":"Rust language documentation and details."}]}}"#,
        ] {
            let (mut socket, _) = listener.accept().await.expect("accept request");
            let mut request = [0_u8; 4096];
            let size = socket.read(&mut request).await.expect("read request");
            let request = String::from_utf8_lossy(&request[..size]);
            requests.push(request.lines().next().unwrap_or_default().to_owned());
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write fixture response");
        }
        requests
    });
    (format!("http://{address}"), task)
}

fn fixture_tool(base: &str) -> WebSearchTool {
    let client = Client::builder()
        .timeout(Duration::from_secs(1))
        .redirect(redirect_policy())
        .build()
        .expect("fixture client");
    WebSearchTool {
        client,
        trust_store: None,
        trust_weight: 0.0,
        endpoints: SearchEndpoints {
            searxng: format!("{base}/searx"),
            duckduckgo: format!("{base}/ddg"),
            wikipedia: format!("{base}/wiki"),
        },
    }
}

fn fixture_tool_with_trust_store(
    base: &str,
    trust_store: TrustStore,
    trust_weight: f64,
) -> WebSearchTool {
    let mut tool = fixture_tool(base);
    tool.trust_store = Some(trust_store);
    tool.trust_weight = trust_weight;
    tool
}

struct PrivateDatabaseDirectory(std::path::PathBuf);

impl PrivateDatabaseDirectory {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "piertanova-search-trust-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("create private search trust directory");
        Self(path)
    }

    fn database_path(&self) -> std::path::PathBuf {
        self.0.join("metadata.db")
    }
}

impl Drop for PrivateDatabaseDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn execute_fixture(
    responses: Vec<(&'static str, u16, &'static str)>,
) -> (String, tokio::task::JoinHandle<()>) {
    execute_fixture_for_query("fixture query", responses).await
}

async fn execute_fixture_for_query(
    query: &str,
    responses: Vec<(&'static str, u16, &'static str)>,
) -> (String, tokio::task::JoinHandle<()>) {
    let (base, server) = fixture_server(responses).await;
    let output = fixture_tool(&base)
        .execute(json!({ "query": query }))
        .await
        .expect("fixture search should return an honest outcome");
    (output, server)
}

#[tokio::test]
async fn test_web_search_schema() {
    let tool = WebSearchTool::default();
    assert_eq!(tool.name(), "web_search");
    let schema = tool.parameters_schema();
    assert!(schema["properties"]["query"].is_object());
    assert!(!tool
        .description()
        .to_ascii_lowercase()
        .contains("fact-check"));
}

#[tokio::test]
async fn uncitable_provider_abstracts_never_enter_durable_source_evidence() {
    for body in [
        r#"{"AbstractText":"A relevant fixture query answer","RelatedTopics":[]}"#,
        r#"{"AbstractText":"A relevant fixture query answer","AbstractURL":"javascript:alert(1)","RelatedTopics":[]}"#,
        r#"{"AbstractText":"A relevant fixture query answer","AbstractURL":"https://user:secret@example.com/answer","RelatedTopics":[]}"#,
    ] {
        let (base, server) = fixture_server(vec![
            ("/searx", 200, r#"{"results":[]}"#),
            ("/ddg", 200, body),
            ("/wiki", 200, r#"{"query":{"search":[]}}"#),
        ])
        .await;
        let result = fixture_tool(&base)
            .execute_result(json!({"query":"fixture query"}))
            .await
            .unwrap();
        assert!(result.sources.is_empty());
        assert!(result.output.contains("No source findings matched"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn contextual_search_emits_explicit_preference_from_private_store() {
    let root = PrivateDatabaseDirectory::new();
    let database = root.database_path();
    let metadata =
        piertanova_memory::MetadataStore::open(&database).expect("open private metadata database");
    let trust_store =
        TrustStore::from_metadata_store(&metadata).expect("share private metadata trust store");
    trust_store
        .set_domain_preference("news.example", Some(1))
        .expect("persist fixture preference");
    let (base, server) = fixture_server(vec![
        ("/searx", 200, r#"{"results":[{"title":"Height report","content":"Mustafa Kemal Atatürk was reported as 1.74 metres tall.","url":"https://news.example/height"}]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;
    let result = fixture_tool_with_trust_store(&base, trust_store, 0.4)
        .execute_result(json!({"query":"Mustafa Kemal Atatürk height"}))
        .await
        .expect("execute private structured search fixture");

    assert_eq!(result.sources.len(), 1);
    assert_eq!(result.sources[0].domain, "news.example");
    assert_eq!(result.sources[0].domain_preference, Some(1));
    assert!(result.sources[0].preference_available);
    assert!(result.output.contains("https://news.example/height"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn partial_success_keeps_urls_and_reports_failed_provider() {
    let (output, server) = execute_fixture_for_query("kept source", vec![
        (
            "/searx",
            200,
            r#"{"results":[{"title":"Kept source","content":"Source snippet","url":"https://docs.example/kept"}]}"#,
        ),
        ("/ddg", 503, "{}"),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;

    assert!(output.contains("https://docs.example/kept"));
    assert!(!output.contains("[Trust:"));
    assert!(output.contains("Partial search"));
    assert!(output.contains("DuckDuckGo API"));
    assert!(!output.contains("Search unavailable"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn structured_quick_results_rank_before_cap_and_preserve_source_provenance() {
    let (base, server) = fixture_server(vec![
        ("/searx", 200, r#"{"results":[{"title":"Rust official guides","content":"Rust official docs and guides for programmers.","url":"https://weak.example/guides"}]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[{"title":"Rust official programming book","snippet":"The official Rust programming language book and reference."}]}}"#),
    ]).await;
    let tool = fixture_tool(&base);
    let result = tool
        .execute_result(json!({"query":"Rust official programming book"}))
        .await
        .unwrap();
    assert_eq!(result.sources.len(), 2);
    assert_eq!(result.sources[0].provider, "Wikipedia");
    assert_eq!(
        result.sources[0].url,
        "https://en.wikipedia.org/wiki/Rust%20official%20programming%20book"
    );
    assert!(result.sources[0].relevance_score > result.sources[1].relevance_score);
    assert!(!result.sources[0].source_id.is_empty());
    assert!(result.output.contains(&result.sources[0].url));
    assert_eq!(
        result
            .sources
            .iter()
            .filter(|source| source.url == "https://weak.example/guides")
            .count(),
        1
    );
    server.await.unwrap();
}

#[tokio::test]
async fn quick_search_keeps_stronger_later_candidate_for_same_url() {
    let (base, server) = fixture_server(vec![
        ("/searx", 200, r#"{"results":[{"title":"Rust ownership","content":"Rust basics","url":"https://rust.example/ownership"},{"title":"Rust ownership and borrowing","content":"Borrowing rules in Rust","url":"https://rust.example/ownership"}]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;
    let result = fixture_tool(&base)
        .execute_result(json!({"query":"Rust ownership borrowing"}))
        .await
        .expect("execute quick duplicate-source fixture");

    assert_eq!(result.sources.len(), 1);
    assert_eq!(result.sources[0].title, "Rust ownership and borrowing");
    assert_eq!(result.sources[0].snippet, "Borrowing rules in Rust");
    server.await.expect("fixture server");
}

#[tokio::test]
async fn fallback_search_filters_entity_collisions_before_result_limit() {
    let (output, server) = execute_fixture_for_query(
        "What was the height of Atatürk",
        vec![
            (
                "/searx",
                200,
                r#"{"results":[{"title":"Atatürk Airport","content":"The airport has two runways.","url":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Airport"},{"title":"Atatürk Mask","content":"A concrete bust of Mustafa Kemal Atatürk.","url":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Mask"},{"title":"Atatürk Viaduct","content":"A road viaduct in Turkey.","url":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Viaduct"},{"title":"Atatürk Monument","content":"A bronze sculpture in Turkey.","url":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Monument"},{"title":"Anıtkabir","content":"The mausoleum of Mustafa Kemal Atatürk.","url":"https://en.wikipedia.org/wiki/An%C4%B1tkabir"},{"title":"News report on Mustafa Kemal Atatürk's stature","content":"The Turkish General Staff report described Atatürk as 1.74 metres tall.","url":"https://news.example/reports/atat%C3%BCrk-height"}]}"#,
            ),
            (
                "/ddg",
                200,
                r#"{"AbstractText":"Atatürk Airport serves Istanbul.","AbstractSource":"Wikipedia","AbstractURL":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Airport","RelatedTopics":[{"Text":"The Atatürk Mask is a monument in Turkey.","FirstURL":"https://en.wikipedia.org/wiki/Atat%C3%BCrk_Mask"}]}"#,
            ),
            (
                "/wiki",
                200,
                r#"{"query":{"search":[{"title":"Atatürk Airport","snippet":"The airport has two runways."},{"title":"Atatürk Mask","snippet":"A concrete bust of Mustafa Kemal Atatürk."},{"title":"Atatürk Viaduct","snippet":"A road viaduct in Turkey."}]}}"#,
            ),
        ],
    )
    .await;

    assert!(output.contains("1.74 metres tall"));
    assert!(output.contains("https://news.example/reports/atat%C3%BCrk-height"));
    assert!(!output.contains("Atatürk Airport"));
    assert!(!output.contains("Atatürk Mask"));
    assert!(!output.contains("Atatürk Viaduct"));
    assert!(!output.contains("Partial search"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn height_search_keeps_paired_human_measurement_and_rejects_object_collision() {
    let (base, server) = fixture_server(vec![
        ("/searx", 200, r#"{"results":[{"title":"Mustafa Kemal Atatürk","content":"Atatürk: 1.74 m (5 ft 8.5 in)","url":"https://news.example/person"},{"title":"Atatürk Monument","content":"Monument dimensions: 1.74 m (5 ft 8.5 in)","url":"https://example.org/monument"},{"title":"Atatürk Mask height","content":"The monument's height is 1.74 m (5 ft 8.5 in)","url":"https://example.org/mask"}]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ]).await;
    let result = fixture_tool(&base)
        .execute_result(json!({"query":"height of Atatürk"}))
        .await
        .expect("execute paired-measurement fixture");

    assert_eq!(result.sources.len(), 1);
    assert_eq!(result.sources[0].url, "https://news.example/person");
    assert!(result.sources[0].snippet.contains("1.74 m (5 ft 8.5 in)"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn irrelevant_fallback_results_report_incomplete_coverage_without_query_retry() {
    let (output, server) = execute_fixture_for_query(
        "What was the height of Mustafa Kemal Atatürk",
        vec![
            ("/searx", 503, "{}"),
            (
                "/ddg",
                200,
                r#"{"AbstractText":"","RelatedTopics":[{"Text":"A monument to Mustafa Kemal Atatürk in Turkey.","FirstURL":"https://example.org/monument"}]}"#,
            ),
            (
                "/wiki",
                200,
                r#"{"query":{"search":[{"title":"Atatürk Mask","snippet":"A large concrete monument depicting Mustafa Kemal Atatürk."},{"title":"Atatürk Viaduct","snippet":"A road viaduct in Turkey."}]}}"#,
            ),
        ],
    )
    .await;

    assert!(output.contains("Search coverage incomplete"));
    assert!(output.contains("provider errors limited this search"));
    assert!(!output.contains("Retry with a more specific query"));
    assert!(!output.contains("Retry web_search"));
    assert!(output.contains("SearXNG (HTTP 503"));
    assert!(output.contains("configured providers or engines reported errors"));
    assert!(!output.contains("Atatürk Airport"));
    assert!(!output.contains("Atatürk Mask"));
    assert!(!output.contains("Atatürk Viaduct"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn malformed_http_200_is_reported_as_provider_unavailable() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 200, "not-json"),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;

    assert!(output.contains("Search coverage incomplete"));
    assert!(
        output.contains("(invalid SearXNG JSON)"),
        "unexpected outcome: {output}"
    );
    assert!(!output.contains("Search unavailable"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn valid_empty_provider_results_are_not_reported_as_outage() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 200, r#"{"results":[]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;

    assert!(output.contains("No source findings matched"));
    assert!(!output.contains("coverage incomplete"));
    assert!(!output.contains("unavailable"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn outcome_wording_tracks_provider_health_and_evidence() {
    let cases = [
        (
            "all providers failed",
            vec![
                ("/searx", 503, "{}"),
                ("/ddg", 503, "{}"),
                ("/wiki", 503, "{}"),
            ],
            "Search unavailable",
        ),
        (
            "partial coverage with no evidence",
            vec![
                ("/searx", 503, "{}"),
                ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
                ("/wiki", 200, r#"{"query":{"search":[]}}"#),
            ],
            "Search coverage incomplete",
        ),
        (
            "successful empty search",
            vec![
                ("/searx", 200, r#"{"results":[]}"#),
                ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
                ("/wiki", 200, r#"{"query":{"search":[]}}"#),
            ],
            "No source findings matched",
        ),
    ];
    for (case, responses, expected) in cases {
        let (output, server) = execute_fixture(responses).await;
        assert!(output.contains(expected), "{case}: {output}");
        server.await.expect("fixture server");
    }
}

#[tokio::test]
async fn searxng_engine_errors_are_partial_failures_even_with_http_200() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 200, r#"{"results":[],"unresponsive_engines":[["engine-one","secret detailed exception"],["engine-two","more private details"]]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;

    assert!(output.contains("Search coverage incomplete"));
    assert!(output.contains("unresponsive engines: engine-one, engine-two"));
    assert!(!output.contains("secret detailed exception"));
    assert!(!output.contains("No source findings matched"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn searxng_engine_failures_with_findings_keep_evidence_and_mark_partial() {
    let (base, server) = fixture_server(vec![
        ("/searx", 200, r#"{"results":[{"title":"Kept source","content":"Useful fixture evidence","url":"https://docs.example/kept"}],"unresponsive_engines":[["engine-one","failure details"]]}"#),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;
    let result = fixture_tool(&base)
        .execute_result(json!({"query":"Kept source"}))
        .await
        .expect("search with useful partial results");

    assert_eq!(result.sources.len(), 1);
    assert!(result.output.contains("https://docs.example/kept"));
    assert!(result.output.contains("Partial search"));
    assert!(result.output.contains("engine-one"));
    assert!(result
        .output
        .contains("Available source findings are shown above"));
    assert!(!result
        .output
        .contains("findings below came from the available online fallback providers"));
    assert!(!result.output.contains("failure details"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn explicit_language_reaches_searx_and_localizes_wikipedia_sources() {
    let (base, server) = language_fixture_server().await;
    let language = SearchLanguage::parse(Some("tr-TR")).expect("supported language");
    let result = fixture_tool(&base)
        .execute_result_with_language(json!({"query":"Rust language"}), &language)
        .await
        .expect("localized search");
    let requests = server.await.expect("fixture server");

    assert!(requests[0].contains("language=tr"));
    assert!(result
        .sources
        .iter()
        .any(|source| source.url == "https://tr.wikipedia.org/wiki/Rust%20language"));
}

#[tokio::test]
async fn omitted_language_keeps_searx_auto_and_english_wikipedia_sources() {
    let (base, server) = language_fixture_server().await;
    let result = fixture_tool(&base)
        .execute_result_with_language(json!({"query":"Rust language"}), &SearchLanguage::default())
        .await
        .expect("default-language search");
    let requests = server.await.expect("fixture server");

    assert!(!requests[0].contains("language="));
    assert!(result
        .sources
        .iter()
        .any(|source| source.url == "https://en.wikipedia.org/wiki/Rust%20language"));
}

#[tokio::test]
async fn malformed_duckduckgo_topic_payload_is_reported_as_provider_outage() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 503, "{}"),
        (
            "/ddg",
            200,
            r#"{"AbstractText":"","RelatedTopics":[{"Text":17,"FirstURL":false}]}"#,
        ),
        ("/wiki", 503, "{}"),
    ])
    .await;

    assert!(output.contains("Search unavailable"));
    assert!(output.contains("DuckDuckGo API"));
    assert!(output.contains("RelatedTopics"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn malformed_only_duckduckgo_entries_do_not_count_as_empty_success() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 503, "{}"),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[{"Name":"Group","Topics":[{"Text":false,"FirstURL":"https://example.test"}]}]}"#),
        ("/wiki", 503, "{}"),
    ])
    .await;

    assert!(output.contains("Search unavailable"));
    assert!(output.contains("DuckDuckGo API"));
    assert!(output.contains("RelatedTopics"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn wrong_typed_duckduckgo_fields_are_reported_as_provider_outage() {
    for body in [
        r#"{"AbstractText":false,"RelatedTopics":[]}"#,
        r#"{"AbstractText":"","RelatedTopics":false}"#,
    ] {
        let (output, server) = execute_fixture(vec![
            ("/searx", 503, "{}"),
            ("/ddg", 200, body),
            ("/wiki", 503, "{}"),
        ])
        .await;

        assert!(output.contains("Search unavailable"));
        assert!(output.contains("DuckDuckGo API"));
        server.await.expect("fixture server");
    }
}

#[tokio::test]
async fn wrong_typed_duckduckgo_metadata_is_reported_as_provider_outage() {
    for body in [
        r#"{"AbstractText":"","RelatedTopics":[],"Heading":7}"#,
        r#"{"AbstractText":"","RelatedTopics":[],"AbstractSource":[]}"#,
        r#"{"AbstractText":"","RelatedTopics":[],"AbstractURL":null}"#,
    ] {
        let (output, server) = execute_fixture(vec![
            ("/searx", 503, "{}"),
            ("/ddg", 200, body),
            ("/wiki", 503, "{}"),
        ])
        .await;

        assert!(output.contains("Search unavailable"));
        assert!(output.contains("DuckDuckGo API"));
        server.await.expect("fixture server");
    }
}

#[tokio::test]
async fn grouped_duckduckgo_topics_keep_findings_during_partial_outage() {
    let (output, server) = execute_fixture_for_query("nested source result", vec![
        ("/searx", 503, "{}"),
        ("/ddg", 200, r#"{"AbstractText":"","RelatedTopics":[{"Name":"Docs","Topics":[{"Text":"Nested source result","FirstURL":"https://docs.example/nested"}]}]}"#),
        ("/wiki", 200, r#"{"query":{"search":[]}}"#),
    ])
    .await;

    assert!(output.contains("Nested source result"));
    assert!(output.contains("https://docs.example/nested"));
    assert!(output.contains("configured providers or engines reported errors"));
    assert!(output.contains("SearXNG"));
    server.await.expect("fixture server");
}

#[tokio::test]
async fn total_provider_outage_is_not_reported_as_no_matches() {
    let (output, server) = execute_fixture(vec![
        ("/searx", 503, "{}"),
        ("/ddg", 503, "{}"),
        ("/wiki", 503, "{}"),
    ])
    .await;

    assert!(output.contains("Search unavailable"));
    assert!(output.contains("SearXNG"));
    assert!(output.contains("DuckDuckGo API"));
    assert!(output.contains("Wikipedia"));
    assert!(!output.contains("No source findings matched"));
    server.await.expect("fixture server");
}
