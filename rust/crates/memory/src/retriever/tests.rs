use super::*;
use crate::{DeterministicTestEmbedder, ONNX_MINILM_DIMENSION as DEFAULT_EMBEDDING_DIMENSION};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::Notify;

fn test_root(label: &str) -> PathBuf {
    static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
    let root = std::env::temp_dir().join(format!(
        "pivon-memory-{label}-{}-{}",
        std::process::id(),
        NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

struct IdentityTestEmbedder {
    inner: DeterministicTestEmbedder,
    model_name: String,
    fail_marker: Option<String>,
}

impl IdentityTestEmbedder {
    fn new(model_name: &str) -> Self {
        Self {
            inner: DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            model_name: model_name.to_string(),
            fail_marker: None,
        }
    }

    fn failing_on(mut self, marker: &str) -> Self {
        self.fail_marker = Some(marker.to_string());
        self
    }
}

#[async_trait::async_trait]
impl EmbeddingProvider for IdentityTestEmbedder {
    fn dimension(&self) -> usize {
        self.inner.dimension()
    }

    fn identity(&self) -> crate::embedder::EmbeddingIdentity {
        let mut identity = self.inner.identity();
        identity.model_name = self.model_name.clone();
        identity
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if self
            .fail_marker
            .as_deref()
            .is_some_and(|marker| texts.iter().any(|text| text.contains(marker)))
        {
            anyhow::bail!("injected embedding failure for staged source");
        }
        self.inner.embed_documents(texts).await
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.inner.embed_query(text).await
    }
}

struct GatedIdentityTestEmbedder {
    inner: IdentityTestEmbedder,
    started: Arc<Notify>,
    release: Arc<Notify>,
    entered: AtomicBool,
}

#[async_trait::async_trait]
impl EmbeddingProvider for GatedIdentityTestEmbedder {
    fn dimension(&self) -> usize {
        self.inner.dimension()
    }

    fn identity(&self) -> crate::embedder::EmbeddingIdentity {
        self.inner.identity()
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if !self.entered.swap(true, Ordering::SeqCst) {
            self.started.notify_one();
            self.release.notified().await;
        }
        self.inner.embed_documents(texts).await
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.inner.embed_query(text).await
    }
}

#[tokio::test]
async fn test_rag_pipeline_end_to_end() {
    let temp_dir = test_root("end-to-end");

    let doc1 = temp_dir.join("architecture.md");
    fs::write(
        &doc1,
        "# Architecture\nPivon is a local AI assistant.\nIt uses TurboVec for high performance vector storage.\nVRAM recovery is sub-10ms.",
    )
    .unwrap();

    let doc2 = temp_dir.join("recipe.txt");
    fs::write(
        &doc2,
        "Recipe for chocolate cookies:\nMix flour, sugar, butter and cocoa powder.\nBake at 180C for 15 minutes.",
    )
    .unwrap();

    let embedder = DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION);
    let chunker = ChunkerConfig {
        max_chunk_tokens: 116,
        overlap_tokens: 20,
    };

    let pipeline = RagPipeline::new(None, None, embedder, chunker).unwrap();

    let stats = pipeline.index_directory(&temp_dir).await.unwrap();
    assert_eq!(stats.files_indexed, 2);
    assert!(stats.chunks_created >= 2);
    assert_eq!(pipeline.vector_count(), stats.chunks_created);

    // Search for architectural terms
    let hits = pipeline
        .search("Pivon TurboVec memory architecture", 3, 0.0)
        .await
        .unwrap();
    assert!(!hits.is_empty());
    assert!(hits[0].content.contains("Pivon"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn packet_b_uses_path_identity_and_replaces_empty_documents() {
    let root = test_root("identity-empty");
    let left = root.join("left.txt");
    let right = root.join("right.txt");
    fs::write(&left, "identical content for two distinct paths").unwrap();
    fs::write(&right, "identical content for two distinct paths").unwrap();

    let pipeline = RagPipeline::new(
        None,
        None,
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = pipeline.index_directory(&root).await.unwrap();
    assert_eq!(stats.files_indexed, 2);
    assert_eq!(pipeline.metadata_store.count_documents().unwrap(), 2);

    fs::write(&left, "").unwrap();
    assert_eq!(pipeline.index_file(&left).await.unwrap(), Some(0));
    assert_eq!(pipeline.metadata_store.count_chunks().unwrap(), 1);
    assert_eq!(pipeline.vector_count(), 1);
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn packet_b_wipe_forces_unchanged_content_to_reembed() {
    let root = test_root("wipe-reindex");
    let source = root.join("source.txt");
    let vectors = root.join("vectors").join("index.tvec");
    let db = root.join("db").join("pivon.db");
    fs::write(&source, "content that must be re-embedded after cache wipe").unwrap();

    let pipeline = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    pipeline.index_directory(&root).await.unwrap();
    assert!(vectors.exists());
    assert!(pipeline.clear_cache().unwrap());
    assert!(!vectors.exists());
    assert_eq!(pipeline.vector_count(), 0);
    let stats = pipeline.index_directory(&root).await.unwrap();
    assert_eq!(stats.files_indexed, 1);
    assert!(vectors.exists());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn packet_b_missing_or_corrupt_index_reports_rebuild_required() {
    let root = test_root("recovery");
    let source = root.join("source.txt");
    let vectors = root.join("vectors").join("index.tvec");
    let db = root.join("db").join("pivon.db");
    fs::write(&source, "durable source content").unwrap();

    let pipeline = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    pipeline.index_directory(&root).await.unwrap();
    drop(pipeline);

    fs::remove_file(&vectors).unwrap();
    let missing = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(missing.search("durable source", 3, 0.0).await.is_err());

    fs::write(&vectors, b"corrupt").unwrap();
    let corrupt = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(corrupt.search("durable source", 3, 0.0).await.is_err());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn p4_partial_scan_rebuilds_all_roots_after_interrupted_update() {
    for reopen in [false, true] {
        let root = test_root("partial-dirty-recovery");
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let source = a.join("one.md");
        fs::write(&source, "OLD apple orchard red fruit").unwrap();
        fs::write(b.join("two.md"), "OTHER ocean blue water").unwrap();
        let db = root.join("fixture.db");
        let vectors = root.join("fixture.tvec");
        let open = || {
            RagPipeline::new(
                Some(&vectors),
                Some(&db),
                DeterministicTestEmbedder::new(64),
                ChunkerConfig::default(),
            )
            .unwrap()
        };
        let writer = open();
        writer.index_directory(&a).await.unwrap();
        writer.index_directory(&b).await.unwrap();
        let stale = open();
        fs::write(&source, "NEW spacecraft lunar rocket").unwrap();
        writer.index_file(&source).await.unwrap();
        drop(writer);
        let reader = if reopen {
            drop(stale);
            open()
        } else {
            stale
        };
        let observer = open();
        assert!(observer.search("old content", 1, 0.0).await.is_err());
        let durable_before = fs::read(&vectors).unwrap();
        // P4: a scan of b alone triggers the complete rebuild, which
        // enumerates a from the index, re-embeds the interrupted update
        // there, and publishes one generation for both folders.
        let partial = reader.index_directory(&b).await.unwrap();
        assert_eq!(partial.files_failed, 0);
        assert_eq!(partial.files_indexed, 2);
        assert_ne!(fs::read(&vectors).unwrap(), durable_before);
        assert!(
            !reader
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );
        assert_eq!(reader.index_directory(&root).await.unwrap().files_failed, 0);
        let hits = reader
            .search("NEW spacecraft lunar rocket", 10, 0.9)
            .await
            .unwrap();
        assert!(hits
            .iter()
            .any(|hit| hit.content == "NEW spacecraft lunar rocket"));
        assert!(
            !reader
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );
        assert_eq!(observer.index_directory(&b).await.unwrap().files_failed, 0);
        drop(observer);
        drop(reader);
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn r05_interrupted_publication_requires_rebuild_and_recovers() {
    let root = test_root("publication-recovery");
    let source = root.join("source.txt");
    let vectors = root.join("vectors").join("index.tvec");
    let db = root.join("db").join("metadata.db");
    fs::write(&source, "initial durable content").unwrap();

    let pipeline = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    pipeline.index_directory(&root).await.unwrap();
    assert!(
        !pipeline
            .metadata_store
            .get_vector_publication_state()
            .unwrap()
            .dirty
    );

    // A metadata commit without the matching vector publication must not
    // hydrate the old vector file after the owner is reopened.
    fs::write(&source, "metadata is newer than the vector artifact").unwrap();
    pipeline.index_file(&source).await.unwrap();
    let dirty = pipeline
        .metadata_store
        .get_vector_publication_state()
        .unwrap();
    assert!(dirty.dirty);
    assert!(dirty.pending_generation.is_some());
    drop(pipeline);

    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(reopened.search("metadata is newer", 3, 0.0).await.is_err());
    reopened.index_directory(&root).await.unwrap();
    assert!(
        !reopened
            .metadata_store
            .get_vector_publication_state()
            .unwrap()
            .dirty
    );

    // Failure before replacement leaves the previous durable artifact
    // intact while the dirty marker still forces recovery on reopen.
    let previous_artifact = fs::read(&vectors).unwrap();
    fs::write(&source, "before replacement interruption").unwrap();
    reopened.index_file(&source).await.unwrap();
    assert!(reopened
        .persist_with_interruption(PersistPoint::BeforeVectorReplace)
        .is_err());
    assert_eq!(fs::read(&vectors).unwrap(), previous_artifact);
    drop(reopened);

    let before_recovery = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(before_recovery
        .search("before replacement", 3, 0.0)
        .await
        .is_err());
    before_recovery.index_directory(&root).await.unwrap();

    // Failure after atomic replacement but before the final SQLite marker
    // is also recoverable and is never treated as a clean generation.
    fs::write(&source, "after replacement interruption").unwrap();
    before_recovery.index_file(&source).await.unwrap();
    assert!(before_recovery
        .persist_with_interruption(PersistPoint::AfterVectorReplace)
        .is_err());
    drop(before_recovery);

    let final_owner = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(final_owner
        .search("after replacement", 3, 0.0)
        .await
        .is_err());
    final_owner.index_directory(&root).await.unwrap();
    let results = final_owner
        .search("after replacement", 3, 0.0)
        .await
        .unwrap();
    assert!(!results.is_empty());
    assert!(
        !final_owner
            .metadata_store
            .get_vector_publication_state()
            .unwrap()
            .dirty
    );

    // A cache wipe is a durable invalidation boundary too: a fresh owner
    // must rebuild rather than silently treating the missing artifact as
    // an empty, clean index.
    assert!(final_owner.clear_cache().unwrap());
    assert!(
        final_owner
            .metadata_store
            .get_vector_publication_state()
            .unwrap()
            .dirty
    );
    drop(final_owner);

    let wiped_owner = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(wiped_owner
        .search("after replacement", 3, 0.0)
        .await
        .is_err());
    wiped_owner.index_directory(&root).await.unwrap();
    assert!(
        !wiped_owner
            .metadata_store
            .get_vector_publication_state()
            .unwrap()
            .dirty
    );

    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn packet_b_rescan_removes_deleted_sources() {
    let root = test_root("deleted-source");
    let source = root.join("source.md");
    fs::write(&source, "source to delete").unwrap();
    let pipeline = RagPipeline::new(
        None,
        None,
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    pipeline.index_directory(&root).await.unwrap();
    fs::remove_file(&source).unwrap();
    let stats = pipeline.index_directory(&root).await.unwrap();
    assert_eq!(stats.files_removed, 1);
    assert_eq!(pipeline.metadata_store.count_documents().unwrap(), 0);
    assert_eq!(pipeline.vector_count(), 0);
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r01_literal_rescan_preserves_sibling_after_reopen() {
    let root = test_root("literal-rescan");
    let folder_a = root.join("data_a");
    let folder_x = root.join("dataXa");
    let source_a = folder_a.join("alpha.txt");
    let source_x = folder_x.join("beta.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_x).unwrap();
    fs::write(&source_a, "alpha source").unwrap();
    fs::write(&source_x, "beta sibling source").unwrap();
    let normalized_source_a = normalize_document_path(&source_a).unwrap();
    let normalized_source_x = normalize_document_path(&source_x).unwrap();

    let first = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    first.index_directory(&folder_a).await.unwrap();
    first.index_directory(&folder_x).await.unwrap();
    drop(first);

    fs::remove_file(&source_a).unwrap();
    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = reopened.index_directory(&folder_a).await.unwrap();
    assert_eq!(stats.files_removed, 1);
    assert!(reopened
        .metadata_store
        .get_document(&normalized_source_x)
        .unwrap()
        .is_some());

    let results = reopened
        .search("beta sibling source", 5, -1.0)
        .await
        .unwrap();
    assert!(results
        .iter()
        .any(|result| result.doc_path == normalized_source_x));
    assert!(!results
        .iter()
        .any(|result| result.doc_path == normalized_source_a));
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r01_traversal_error_preserves_uncertain_records() {
    let root = test_root("traversal-error");
    let source = root.join("source.txt");
    fs::write(&source, "source that must remain on uncertain rescan").unwrap();
    let normalized_source = normalize_document_path(&source).unwrap();
    let pipeline = RagPipeline::new(
        None,
        None,
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    pipeline.index_directory(&root).await.unwrap();
    fs::remove_file(&source).unwrap();

    let missing = root.join("missing-subtree");
    let traversal_error = WalkDir::new(&missing)
        .into_iter()
        .next()
        .expect("missing root produces a traversal result")
        .expect_err("missing root produces a traversal error");
    let entries = WalkDir::new(&root)
        .into_iter()
        .chain(std::iter::once(Err(traversal_error)));
    let stats = pipeline
        .index_directory_entries(&root, &normalize_document_path(&root).unwrap(), entries)
        .await
        .unwrap();

    assert_eq!(stats.files_removed, 0);
    assert_eq!(stats.files_failed, 1);
    assert!(stats
        .failures
        .iter()
        .any(|failure| failure.contains("Failed to walk")));
    assert!(pipeline
        .metadata_store
        .get_document(&normalized_source)
        .unwrap()
        .is_some());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn packet_d_embedding_identity_requires_rebuild() {
    let root = test_root("embedding-identity");
    let source = root.join("source.md");
    let vectors = root.join("vectors").join("index.tvec");
    let db = root.join("db").join("pivon.db");
    fs::write(&source, "embedding identity must be stable").unwrap();

    let first = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    first.index_directory(&root).await.unwrap();
    drop(first);

    let second = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("different-model"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let error = second.search("stable", 3, 0.0).await.unwrap_err();
    assert!(error.to_string().contains("embedding identity"));
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r07_identity_rebuild_requires_complete_coverage_and_preserves_old_index() {
    let root = test_root("complete-rebuild");
    let folder_a = root.join("a");
    let folder_b = root.join("b");
    let unrelated = root.join("unrelated");
    let source_a = folder_a.join("a.txt");
    let source_b = folder_b.join("b.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(&source_a, "alpha rebuild source").unwrap();
    fs::write(&source_b, "beta rebuild source").unwrap();

    let initial = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-one"),
        ChunkerConfig::default(),
    )
    .unwrap();
    initial.index_directory(&root).await.unwrap();
    let old_artifact = fs::read(&vectors).unwrap();
    drop(initial);

    let partial = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-two"),
        ChunkerConfig::default(),
    )
    .unwrap();
    // P4: scanning only folder_a enumerates folder_b from the index and
    // publishes ONE complete replacement generation for both roots.
    let partial_stats = partial.index_directory(&folder_a).await.unwrap();
    assert_eq!(partial_stats.files_failed, 0);
    assert_eq!(partial_stats.files_indexed, 2);
    assert_ne!(fs::read(&vectors).unwrap(), old_artifact);
    assert!(!partial
        .search("alpha rebuild", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    assert!(!partial
        .search("beta rebuild", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    let two_artifact = fs::read(&vectors).unwrap();
    drop(partial);

    // A missing second root still preserves the last-good generation.
    let missing_owner = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-three"),
        ChunkerConfig::default(),
    )
    .unwrap();
    fs::remove_file(&source_b).unwrap();
    let missing_stats = missing_owner.index_directory(&folder_a).await.unwrap();
    assert!(missing_stats.files_failed > 0);
    assert_eq!(fs::read(&vectors).unwrap(), two_artifact);
    assert!(missing_owner.search("alpha rebuild", 3, 0.0).await.is_err());
    fs::write(&source_b, "beta rebuild source").unwrap();

    // Even an unrelated trigger scan rebuilds every enumerated root once
    // the previously missing source is present again.
    let unrelated_stats = missing_owner.index_directory(&unrelated).await.unwrap();
    assert_eq!(unrelated_stats.files_failed, 0);
    assert_eq!(unrelated_stats.files_indexed, 2);
    let three_artifact = fs::read(&vectors).unwrap();
    assert_ne!(three_artifact, two_artifact);
    drop(missing_owner);

    let failing = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-four").failing_on("beta rebuild"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let failed_embedding = failing.index_directory(&folder_a).await.unwrap();
    assert!(failed_embedding.files_failed > 0);
    assert_eq!(fs::read(&vectors).unwrap(), three_artifact);

    let rebuilt = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-four"),
        ChunkerConfig::default(),
    )
    .unwrap();
    fs::write(folder_b.join("unregistered.txt"), "not authorized by folder A").unwrap();
    let stats = rebuilt.index_directory(&folder_a).await.unwrap();
    assert_eq!(stats.files_failed, 0);
    assert_eq!(stats.files_indexed, 2);
    assert_ne!(fs::read(&vectors).unwrap(), three_artifact);
    let loaded = TurboVecIndex::load_from_disk(&vectors).unwrap();
    assert!(loaded
        .embedding_identity()
        .is_some_and(|identity| identity.contains("space-four")));
    drop(rebuilt);

    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-four"),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(!reopened
        .search("alpha rebuild", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    assert!(!reopened
        .search("beta rebuild", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn p4_multi_root_rebuild_from_single_root_and_deleted_doc_stays_absent() {
    let root = test_root("p4-multi-root");
    let folder_a = root.join("a");
    let folder_b = root.join("b");
    let folder_c = root.join("c");
    let source_a = folder_a.join("a.txt");
    let source_b = folder_b.join("b.txt");
    let source_c = folder_c.join("deleted.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();
    fs::create_dir_all(&folder_c).unwrap();
    fs::write(&source_a, "alpha p4 multi root source").unwrap();
    fs::write(&source_b, "beta p4 multi root source").unwrap();
    fs::write(&source_c, "P1_DELETED_MARKER_7F3A9C in deleted document").unwrap();

    let initial = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-one"),
        ChunkerConfig::default(),
    )
    .unwrap();
    initial.index_directory(&folder_a).await.unwrap();
    initial.index_directory(&folder_b).await.unwrap();
    initial.index_directory(&folder_c).await.unwrap();
    assert_eq!(initial.metadata_store.count_documents().unwrap(), 3);

    // The P1-style deletion: file removed and a rescan of its folder drops
    // the document. A later embedding-space rebuild must not resurrect it.
    fs::remove_file(&source_c).unwrap();
    let rescan = initial.index_directory(&folder_c).await.unwrap();
    assert_eq!(rescan.files_removed, 1);
    assert_eq!(initial.metadata_store.count_documents().unwrap(), 2);
    let old_artifact = fs::read(&vectors).unwrap();
    drop(initial);

    let rebuilt = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-two"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = rebuilt.index_directory(&folder_a).await.unwrap();
    assert_eq!(stats.files_failed, 0);
    assert_eq!(stats.files_indexed, 2);
    assert_ne!(fs::read(&vectors).unwrap(), old_artifact);
    assert!(!rebuilt
        .search("alpha p4 multi root", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    assert!(!rebuilt
        .search("beta p4 multi root", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    // search returns the top-k nearest live chunks for any query at
    // min_score -1.0, so emptiness is not the absent-check here: no hit
    // may be the deleted document or carry its marker text.
    let marker_hits = rebuilt
        .search("P1_DELETED_MARKER_7F3A9C", 5, -1.0)
        .await
        .unwrap();
    assert!(marker_hits
        .iter()
        .all(|hit| !hit.content.contains("P1_DELETED_MARKER_7F3A9C")));
    assert!(marker_hits
        .iter()
        .all(|hit| !hit.doc_path.ends_with("deleted.txt")));
    assert!(rebuilt
        .search("P1_DELETED_MARKER_7F3A9C", 5, 0.9)
        .await
        .unwrap()
        .is_empty());
    let documents = rebuilt.metadata_store.list_documents().unwrap();
    assert_eq!(documents.len(), 2);
    assert!(documents.iter().all(|doc| !doc.path.ends_with("deleted.txt")));

    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-two"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let marker_hits = reopened
        .search("P1_DELETED_MARKER_7F3A9C", 5, -1.0)
        .await
        .unwrap();
    assert!(marker_hits
        .iter()
        .all(|hit| !hit.content.contains("P1_DELETED_MARKER_7F3A9C")));
    assert!(marker_hits
        .iter()
        .all(|hit| !hit.doc_path.ends_with("deleted.txt")));
    assert!(reopened
        .search("P1_DELETED_MARKER_7F3A9C", 5, 0.9)
        .await
        .unwrap()
        .is_empty());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn p4_multi_root_rebuild_second_root_failure_preserves_last_good() {
    let root = test_root("p4-second-root-failure");
    let folder_a = root.join("a");
    let folder_b = root.join("b");
    let source_a = folder_a.join("a.txt");
    let source_b = folder_b.join("b.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();
    fs::write(&source_a, "alpha second root source").unwrap();
    fs::write(&source_b, "beta second root source").unwrap();

    let initial = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-one"),
        ChunkerConfig::default(),
    )
    .unwrap();
    initial.index_directory(&folder_a).await.unwrap();
    initial.index_directory(&folder_b).await.unwrap();
    let last_good = fs::read(&vectors).unwrap();
    drop(initial);

    let failing = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-two").failing_on("beta second root"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = failing.index_directory(&folder_a).await.unwrap();
    assert!(stats.files_failed > 0);
    assert_eq!(fs::read(&vectors).unwrap(), last_good);
    assert!(failing.search("alpha second root", 3, 0.0).await.is_err());
    drop(failing);

    let rebuilt = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-two"),
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = rebuilt.index_directory(&folder_a).await.unwrap();
    assert_eq!(stats.files_failed, 0);
    assert_eq!(stats.files_indexed, 2);
    assert_ne!(fs::read(&vectors).unwrap(), last_good);
    assert!(!rebuilt
        .search("beta second root", 3, 0.0)
        .await
        .unwrap()
        .is_empty());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r07_concurrent_metadata_change_aborts_staged_rebuild() {
    let root = test_root("rebuild-concurrent-change");
    let source_a = root.join("a.txt");
    let source_b = root.join("b.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::write(&source_a, "alpha concurrent source").unwrap();
    fs::write(&source_b, "beta concurrent source").unwrap();

    let initial = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-one"),
        ChunkerConfig::default(),
    )
    .unwrap();
    initial.index_directory(&root).await.unwrap();
    let old_artifact = fs::read(&vectors).unwrap();
    drop(initial);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let rebuilding = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        GatedIdentityTestEmbedder {
            inner: IdentityTestEmbedder::new("space-two"),
            started: started.clone(),
            release: release.clone(),
            entered: AtomicBool::new(false),
        },
        ChunkerConfig::default(),
    )
    .unwrap();
    let rebuilding_task = {
        let pipeline = rebuilding.clone();
        let root = root.clone();
        tokio::spawn(async move { pipeline.index_directory(&root).await.unwrap() })
    };
    started.notified().await;

    let external = MetadataStore::open(&db).unwrap();
    let normalized_b = normalize_document_path(&source_b).unwrap();
    external
        .insert_or_update_document(
            &stable_document_id(&normalized_b),
            &normalized_b,
            &RagPipeline::compute_sha256("external metadata change"),
            &[],
        )
        .unwrap();
    release.notify_one();

    let stats = rebuilding_task.await.unwrap();
    assert!(stats.files_failed > 0);
    assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
    assert!(rebuilding.search("alpha concurrent", 3, 0.0).await.is_err());
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r07_rejects_invalid_injected_embedding_at_pipeline_boundary() {
    let root = test_root("invalid-rebuild-embedding");
    let source = root.join("source.txt");
    fs::write(&source, "invalid embedding source").unwrap();
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");

    let valid = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        IdentityTestEmbedder::new("space-one"),
        ChunkerConfig::default(),
    )
    .unwrap();
    valid.index_directory(&root).await.unwrap();
    let old_artifact = fs::read(&vectors).unwrap();
    drop(valid);

    struct InvalidProvider;
    #[async_trait::async_trait]
    impl EmbeddingProvider for InvalidProvider {
        fn dimension(&self) -> usize {
            DEFAULT_EMBEDDING_DIMENSION
        }

        fn identity(&self) -> crate::embedder::EmbeddingIdentity {
            let mut identity =
                DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION).identity();
            identity.model_name = "space-two".to_string();
            identity
        }

        async fn embed_documents(&self, _texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            Ok(vec![vec![f32::NAN; DEFAULT_EMBEDDING_DIMENSION]])
        }

        async fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
            Ok(vec![f32::NAN; DEFAULT_EMBEDDING_DIMENSION])
        }
    }

    let invalid = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        InvalidProvider,
        ChunkerConfig::default(),
    )
    .unwrap();
    let stats = invalid.index_directory(&root).await.unwrap();
    assert!(stats.files_failed > 0);
    assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r06_independent_owners_refresh_before_mutating() {
    let root = test_root("independent-owners");
    let source_a = root.join("a.txt");
    let source_b = root.join("b.txt");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::write(&source_a, "alpha owner content").unwrap();
    fs::write(&source_b, "beta owner content").unwrap();

    // The deterministic provider is deliberately test-only; no configured
    // model or executable path is consulted by this isolated fixture.
    let first = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    let second = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();

    first.index_file(&source_a).await.unwrap();
    let stale_persist = second.persist().unwrap_err();
    assert!(stale_persist.to_string().contains("requires rebuild"));
    first.persist().unwrap();

    let stale_reader_results = second.search("alpha owner", 5, -1.0).await.unwrap();
    assert!(stale_reader_results
        .iter()
        .any(|result| result.doc_path == normalize_document_path(&source_a).unwrap()));

    // `second` was opened before A published. Its mutation must refresh A
    // under the cross-process lock instead of overwriting A's vectors.
    second.index_file(&source_b).await.unwrap();
    second.persist().unwrap();
    assert_eq!(second.metadata_store.count_documents().unwrap(), 2);

    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(reopened
        .search("alpha owner", 5, -1.0)
        .await
        .unwrap()
        .iter()
        .any(|result| result.doc_path == normalize_document_path(&source_a).unwrap()));
    assert!(reopened
        .search("beta owner", 5, -1.0)
        .await
        .unwrap()
        .iter()
        .any(|result| result.doc_path == normalize_document_path(&source_b).unwrap()));
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn r06_competing_directory_owners_serialize_full_publication() {
    let root = test_root("competing-owners");
    let folder_a = root.join("folder-a");
    let folder_b = root.join("folder-b");
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();
    fs::write(folder_a.join("a.txt"), "concurrent alpha content").unwrap();
    fs::write(folder_b.join("b.txt"), "concurrent beta content").unwrap();

    let first = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    let second = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();

    let (first_result, second_result) = tokio::join!(
        first.index_directory(&folder_a),
        second.index_directory(&folder_b)
    );
    first_result.unwrap();
    second_result.unwrap();

    let reopened = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert_eq!(reopened.metadata_store.count_documents().unwrap(), 2);
    assert_eq!(reopened.vector_count(), 2);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn r06_process_lock_timeout_is_retryable_and_process_exit_releases() {
    let root = test_root("process-lock");
    let lock_path = root.join("state").join("index.tvec.lock");
    let ready_path = root.join("ready");
    let release_path = root.join("release");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "retriever::tests::r06_lock_child_holds_until_process_exit",
            "--nocapture",
        ])
        .env("PIVON_R06_CHILD_LOCK", &lock_path)
        .env("PIVON_R06_CHILD_READY", &ready_path)
        .env("PIVON_R06_CHILD_RELEASE", &release_path)
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready_path.exists() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(
        ready_path.exists(),
        "child process did not acquire RAG lock"
    );

    let timeout_error =
        match DurableFileLock::acquire_with_timeout(&lock_path, Duration::from_millis(75)) {
            Ok(_) => panic!("a competing RAG writer unexpectedly acquired the lock"),
            Err(error) => error,
        };
    assert!(timeout_error.to_string().contains("retryable"));

    fs::write(&release_path, b"exit").unwrap();
    assert!(child.wait().unwrap().success());
    let recovered = DurableFileLock::acquire_with_timeout(&lock_path, Duration::from_secs(1));
    assert!(recovered.is_ok(), "OS-released RAG lock did not recover");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn r06_private_subprocess_harness_preserves_shared_root_updates() {
    let runtime = tokio::runtime::Runtime::new().unwrap();

    let sequential_root = test_root("subprocess-sequential");
    fs::write(sequential_root.join("a.txt"), "subprocess alpha content").unwrap();
    fs::write(sequential_root.join("b.txt"), "subprocess beta content").unwrap();
    assert!(spawn_r06_pipeline_child(&sequential_root, "a")
        .wait()
        .unwrap()
        .success());
    assert!(spawn_r06_pipeline_child(&sequential_root, "b")
        .wait()
        .unwrap()
        .success());
    let sequential = RagPipeline::new(
        Some(&sequential_root.join("state").join("index.tvec")),
        Some(&sequential_root.join("state").join("metadata.db")),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert_eq!(sequential.metadata_store.count_documents().unwrap(), 2);

    let competing_root = test_root("subprocess-competing");
    fs::write(competing_root.join("a.txt"), "competing alpha content").unwrap();
    fs::write(competing_root.join("b.txt"), "competing beta content").unwrap();
    let mut child_a = spawn_r06_pipeline_child(&competing_root, "a");
    let mut child_b = spawn_r06_pipeline_child(&competing_root, "b");
    assert!(child_a.wait().unwrap().success());
    assert!(child_b.wait().unwrap().success());
    let competing = RagPipeline::new(
        Some(&competing_root.join("state").join("index.tvec")),
        Some(&competing_root.join("state").join("metadata.db")),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert_eq!(competing.metadata_store.count_documents().unwrap(), 2);
    assert_eq!(competing.vector_count(), 2);

    let interrupted_root = test_root("subprocess-interrupted");
    let interrupted_source = interrupted_root.join("source.txt");
    fs::write(&interrupted_source, "interrupted subprocess content").unwrap();
    assert!(spawn_r06_pipeline_child(&interrupted_root, "interrupt")
        .wait()
        .unwrap()
        .success());
    let interrupted = RagPipeline::new(
        Some(&interrupted_root.join("state").join("index.tvec")),
        Some(&interrupted_root.join("state").join("metadata.db")),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    assert!(runtime
        .block_on(interrupted.search("interrupted subprocess", 3, 0.0))
        .is_err());
    runtime
        .block_on(interrupted.index_directory(&interrupted_root))
        .unwrap();
    assert!(!runtime
        .block_on(interrupted.search("interrupted subprocess", 3, 0.0))
        .unwrap()
        .is_empty());

    let _ = fs::remove_dir_all(sequential_root);
    let _ = fs::remove_dir_all(competing_root);
    let _ = fs::remove_dir_all(interrupted_root);
}

fn spawn_r06_pipeline_child(root: &Path, role: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "retriever::tests::r06_pipeline_child_updates_shared_root",
            "--nocapture",
        ])
        .env("PIVON_R06_PIPELINE_ROOT", root)
        .env("PIVON_R06_PIPELINE_ROLE", role)
        .spawn()
        .unwrap()
}

#[test]
fn r06_pipeline_child_updates_shared_root() {
    let Ok(root) = std::env::var("PIVON_R06_PIPELINE_ROOT") else {
        return;
    };
    let role = std::env::var("PIVON_R06_PIPELINE_ROLE").unwrap();
    let root = PathBuf::from(root);
    let source = root.join(match role.as_str() {
        "b" => "b.txt",
        "interrupt" => "source.txt",
        _ => "a.txt",
    });
    let vectors = root.join("state").join("index.tvec");
    let db = root.join("state").join("metadata.db");
    let pipeline = RagPipeline::new(
        Some(&vectors),
        Some(&db),
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    if role == "interrupt" {
        runtime.block_on(pipeline.index_file(&source)).unwrap();
        std::process::exit(0);
    }
    runtime
        .block_on(pipeline.index_file_and_persist(&source))
        .unwrap();
}

#[test]
fn r06_lock_child_holds_until_process_exit() {
    let Ok(lock_path) = std::env::var("PIVON_R06_CHILD_LOCK") else {
        return;
    };
    let ready_path = PathBuf::from(std::env::var("PIVON_R06_CHILD_READY").unwrap());
    let release_path = PathBuf::from(std::env::var("PIVON_R06_CHILD_RELEASE").unwrap());
    let _lock = DurableFileLock::acquire(Path::new(&lock_path)).unwrap();
    fs::write(ready_path, b"ready").unwrap();
    while !release_path.exists() {
        thread::yield_now();
    }
    // Deliberately bypass Drop so the operating system, rather than the
    // test helper, proves that a dead writer cannot strand the lock.
    std::process::exit(0);
}

struct SubwordTestEmbedder {
    max_tokens: usize,
}

#[async_trait::async_trait]
impl crate::embedder::EmbeddingProvider for SubwordTestEmbedder {
    fn dimension(&self) -> usize {
        DEFAULT_EMBEDDING_DIMENSION
    }

    fn max_content_tokens(&self) -> usize {
        self.max_tokens
    }

    fn count_content_tokens(&self, text: &str) -> usize {
        // Simulate SentencePiece subword expansion (e.g. Turkish agglutinative words).
        text.split_whitespace()
            .map(|word| word.chars().count().div_ceil(4).max(1))
            .sum()
    }

    fn identity(&self) -> crate::embedder::EmbeddingIdentity {
        crate::embedder::EmbeddingIdentity {
            endpoint_url: "test://subword".to_string(),
            model_name: "subword-test".to_string(),
            model_fingerprint: "subword-test".to_string(),
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            query_prefix: String::new(),
            document_prefix: String::new(),
            pooling: "mean".to_string(),
            normalization: "l2".to_string(),
        }
    }

    async fn embed_documents(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|_| vec![0.1; DEFAULT_EMBEDDING_DIMENSION])
            .collect())
    }

    async fn embed_query(&self, _text: &str) -> anyhow::Result<Vec<f32>> {
        Ok(vec![0.1; DEFAULT_EMBEDDING_DIMENSION])
    }
}

#[test]
fn token_bounded_chunker_handles_multilingual_paragraphs_and_preserves_tail_facts() {
    let embedder = SubwordTestEmbedder { max_tokens: 126 };
    let pipeline = RagPipeline::new(
        None,
        None,
        SubwordTestEmbedder { max_tokens: 126 },
        ChunkerConfig {
            max_chunk_tokens: 500, // Must clamp to embedder.max_content_tokens() (126)
            overlap_tokens: 20,
        },
    )
    .unwrap();

    // Long multi-paragraph English + Turkish document with facts at start, middle, and end.
    let mut lines = Vec::new();
    lines.push(
        "EN-START-FACT: The aurora observatory operates on a 42-minute telemetry cycle."
            .to_string(),
    );
    for i in 0..25 {
        lines.push(format!(
            "Paragraph line {i}: Local desktop assistants index personal notes into compact vector passages without external cloud calls."
        ));
    }
    lines.push("TR-MIDDLE-FACT: Yerel yapay zeka asistanı belgeleri 116 tokenlik parçalara ayırarak hızlı arama sağlar.".to_string());
    for i in 0..25 {
        lines.push(format!(
            "Türkçe paragraf satırı {i}: Uzun cümleler ve eklemeli kelimeler anlam bütünlüğü korunarak cümle sınırlarından bölünür."
        ));
    }
    lines.push(
        "TAIL-FACT: Emergency coolant valve B7 closes automatically at 91 degrees Celsius."
            .to_string(),
    );
    let doc = lines.join("\n");

    let chunks = pipeline.chunk_document("multilingual.md", &doc);
    assert!(chunks.len() >= 4, "expected multiple token-bounded chunks");

    for chunk in &chunks {
        let measured = embedder.count_content_tokens(&chunk.content);
        assert_eq!(chunk.token_count, measured);
        assert!(
            measured <= 126,
            "chunk {} exceeded 126 tokens: {}",
            chunk.chunk_index,
            measured
        );
        assert!(chunk.start_line >= 1);
        assert!(chunk.end_line >= chunk.start_line);
        assert!(chunk.end_line <= lines.len());
    }

    let joined: String = chunks
        .iter()
        .map(|c| c.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("EN-START-FACT"));
    assert!(joined.contains("TR-MIDDLE-FACT"));
    assert!(joined.contains("TAIL-FACT"));

    // Verify overlap between successive chunks.
    let has_overlap = chunks.windows(2).any(|w| {
        let prev_words: std::collections::HashSet<&str> = w[0].content.split_whitespace().collect();
        w[1].content
            .split_whitespace()
            .any(|word| prev_words.contains(word))
    });
    assert!(
        has_overlap,
        "expected token overlap between consecutive chunks"
    );
}

#[test]
fn token_bounded_chunker_splits_single_long_line_en_tr_and_oversized_word() {
    let embedder = SubwordTestEmbedder { max_tokens: 126 };
    let pipeline = RagPipeline::new(
        None,
        None,
        SubwordTestEmbedder { max_tokens: 126 },
        ChunkerConfig::default(), // 116 max, 20 overlap
    )
    .unwrap();

    let single_line_en = (0..30)
        .map(|i| {
            format!(
                "Sentence {i} explains how token-bounded chunking avoids silent MiniLM truncation."
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let single_line_tr = (0..30)
        .map(|i| {
            format!(
                "Cümle {i} Türkçe eklemeli sözcüklerin belirlenen sınır içinde kalmasını doğrular!"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let oversized_word = "abcdefghij".repeat(80); // 800 chars, ~200 subword tokens in SubwordTestEmbedder

    let doc = format!("{single_line_en}\n{single_line_tr} FINAL_TAIL_TOKEN.\n{oversized_word}");
    let chunks = pipeline.chunk_document("single_lines.txt", &doc);
    assert!(chunks.len() >= 6);

    for chunk in &chunks {
        let measured = embedder.count_content_tokens(&chunk.content);
        assert_eq!(chunk.token_count, measured);
        assert!(
            measured <= 116,
            "chunk {} exceeded max_chunk_tokens 116: {}",
            chunk.chunk_index,
            measured
        );
        assert!(chunk.start_line >= 1 && chunk.end_line <= 3);
    }

    assert!(chunks
        .iter()
        .any(|c| c.content.contains("FINAL_TAIL_TOKEN")));
}

#[test]
fn onnx_minilm_tokenizer_counts_and_bounds_chunks_when_model_present() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let model_dir = PathBuf::from(home)
        .join("Projects/local-model-storage/embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx");
    if !crate::embedder::is_valid_onnx_embedder_dir(&model_dir) {
        return;
    }

    let embedder = crate::embedder::OnnxMiniLmEmbedder::new(&model_dir).unwrap();
    assert_eq!(
        embedder.max_content_tokens(),
        crate::embedder::ONNX_MINILM_MAX_CONTENT_TOKENS
    );
    assert_eq!(embedder.max_content_tokens(), 126);

    let pipeline = RagPipeline::new(
        None,
        None,
        crate::embedder::OnnxMiniLmEmbedder::new(&model_dir).unwrap(),
        ChunkerConfig::default(),
    )
    .unwrap();

    let long_tr_en = (0..40)
        .map(|i| {
            format!(
                "Kayıt {i}: Çevrimdışı belge dizinleme sırasında hiçbir önemli bilgi sessizce kesilmemelidir. Entry {i}: All tail facts remain searchable."
            )
        })
        .collect::<Vec<_>>()
        .join(" ");

    let chunks = pipeline.chunk_document("real_minilm.txt", &long_tr_en);
    assert!(chunks.len() >= 5);
    for chunk in &chunks {
        let measured = embedder.count_content_tokens(&chunk.content);
        assert!(
            measured <= 126,
            "MiniLM chunk {} exceeded 126 content tokens: {}",
            chunk.chunk_index,
            measured
        );
        assert_eq!(chunk.token_count, measured);
    }
    assert!(chunks
        .last()
        .unwrap()
        .content
        .contains("All tail facts remain searchable."));
}

#[tokio::test]
async fn index_directory_checks_ignored_dirs_relative_to_scan_root() {
    let root = test_root("ignored-relative");
    let notes_root = root.join("build").join("notes");
    let ignored_sub = notes_root.join("target");
    fs::create_dir_all(&notes_root).unwrap();
    fs::create_dir_all(&ignored_sub).unwrap();

    let kept_file = notes_root.join("architecture.md");
    fs::write(&kept_file, "Notes under a parent build directory remain indexed.").unwrap();
    let ignored_file = ignored_sub.join("artifact.rs");
    fs::write(&ignored_file, "fn ignored() {}").unwrap();

    let pipeline = RagPipeline::new(
        None,
        None,
        DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
        ChunkerConfig::default(),
    )
    .unwrap();

    let stats = pipeline.index_directory(&notes_root).await.unwrap();
    assert_eq!(stats.files_indexed, 1);
    assert!(pipeline
        .metadata_store
        .get_document(&normalize_document_path(&kept_file).unwrap())
        .unwrap()
        .is_some());
    assert!(pipeline
        .metadata_store
        .get_document(&normalize_document_path(&ignored_file).unwrap())
        .unwrap()
        .is_none());

    let _ = fs::remove_dir_all(root);
}
