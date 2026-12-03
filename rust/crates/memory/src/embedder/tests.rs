use super::*;

#[tokio::test]
async fn unavailable_embedder_fails_closed_without_network() {
    let embedder = UnavailableEmbedder::new("MiniLM model missing");

    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Missing(ref msg) if msg == "MiniLM model missing"
    ));
    let error = embedder
        .embed_query("hello")
        .await
        .expect_err("unavailable embedder must fail closed");
    assert!(matches!(
        error.downcast_ref::<EmbeddingError>(),
        Some(EmbeddingError::Unavailable(_))
    ));
}

#[test]
fn test_l2_normalization() {
    let raw = vec![3.0, 4.0, 0.0];
    let normalized = l2_normalize(&raw);
    assert!((normalized[0] - 0.6).abs() < 1e-5);
    assert!((normalized[1] - 0.8).abs() < 1e-5);
    assert!((normalized[2] - 0.0).abs() < 1e-5);
}

#[tokio::test]
async fn deterministic_provider_is_test_scoped() {
    let provider = DeterministicTestEmbedder::new(ONNX_MINILM_DIMENSION);
    assert_eq!(provider.dimension(), ONNX_MINILM_DIMENSION);
    assert_eq!(provider.identity().endpoint_url, "test://deterministic");
    let vec = provider.embed_query("hello").await.unwrap();
    assert_eq!(vec.len(), ONNX_MINILM_DIMENSION);
}
