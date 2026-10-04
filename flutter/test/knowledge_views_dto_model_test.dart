import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/knowledge_embedding_status_model.dart';
import 'package:piertanova/data/models/knowledge_ingestion_stats_model.dart';
import 'package:piertanova/data/models/knowledge_search_result_model.dart';
import 'package:piertanova/data/models/scheduled_task_run_model.dart';
import 'package:piertanova/data/models/skill_catalog_snapshot_model.dart';

void main() {
  test('embedding status accepts Rust externally tagged enum DTOs', () {
    final missing = KnowledgeEmbeddingStatusModel.fromJson(
      {'Missing': 'configured CPU model is absent'},
    );
    final starting = KnowledgeEmbeddingStatusModel.fromJson(
      {'Starting': null},
    );

    expect(missing.phase, KnowledgeEmbeddingPhase.missing);
    expect(missing.detail, 'configured CPU model is absent');
    expect(starting.phase, KnowledgeEmbeddingPhase.starting);
  });

  test('indexing DTO preserves counts and per-file failure details', () {
    final stats = KnowledgeIngestionStatsModel.fromJson({
      'files_indexed': 3,
      'files_skipped': 2,
      'chunks_created': 7,
      'files_removed': 1,
      'files_failed': 1,
      'failures': ['notes.md: permission denied'],
      'elapsed_ms': 45,
    });

    expect(stats.filesIndexed, 3);
    expect(stats.filesSkipped, 2);
    expect(stats.chunksCreated, 7);
    expect(stats.filesRemoved, 1);
    expect(stats.filesFailed, 1);
    expect(stats.failures, ['notes.md: permission denied']);
    expect(stats.elapsedMs, 45);
    expect(stats.hasPartialFailures, isTrue);
    expect(
      () => KnowledgeIngestionStatsModel.fromJson({
        'files_indexed': 1.5,
        'files_skipped': 0,
        'chunks_created': 1,
        'files_removed': 0,
        'files_failed': 0,
        'failures': <String>[],
        'elapsed_ms': 1,
      }),
      throwsFormatException,
    );
  });

  test('search DTO maps Rust chunk fields without changing the score', () {
    final result = KnowledgeSearchResultModel.fromJson({
      'chunk_id': 'chunk-1',
      'doc_path': 'C:/notes/project.md',
      'chunk_index': 2,
      'start_line': 14,
      'end_line': 20,
      'score': 0.735,
      'content': 'Rust owns the local index.',
    });

    expect(result.documentPath, 'C:/notes/project.md');
    expect(result.chunkIndex, 2);
    expect(result.startLine, 14);
    expect(result.endLine, 20);
    expect(result.score, 0.735);
    expect(result.content, 'Rust owns the local index.');
  });

  test(
      'skill snapshot keeps roots with distinct unavailable and partial states',
      () {
    final snapshot = SkillCatalogSnapshotModel.fromJson({
      'skills': [
        {
          'name': 'notes-helper',
          'version': '1.0',
          'description': 'Summarizes local notes.',
        },
      ],
      'sources': [
        {
          'source_id': 'workspace_skills',
          'phase': 'partial',
          'discovered_count': 1,
          'error': 'One manifest could not be read',
        },
        {
          'source_id': 'workspace_legacy',
          'phase': 'unavailable',
          'discovered_count': 0,
          'error': 'Folder scan failed',
        },
      ],
    });

    expect(snapshot.skills.single.name, 'notes-helper');
    expect(snapshot.sources[0].phase, SkillSourcePhase.partial);
    expect(snapshot.sources[0].displayName, 'Workspace .agents skills');
    expect(snapshot.sources[1].phase, SkillSourcePhase.unavailable);
    expect(snapshot.sources[1].displayName, 'Workspace .skills fallback');
  });

  test('scheduled task run DTO includes the full durable outcome', () {
    final run = ScheduledTaskRunModel.fromJson({
      'run_id': 'run-1',
      'task_id': 'task-1',
      'occurrence_at': 100,
      'task_revision': 4,
      'owner_id': 'instance-1',
      'attempt': 2,
      'claimed_at': 101,
      'started_at': 102,
      'finished_at': 106,
      'status': 'needs-review',
      'result': 'Partial output',
      'transcript_ref': 'session:run-1',
      'error': 'Notifier cleanup is uncertain',
      'result_truncated': true,
    });

    expect(run.runId, 'run-1');
    expect(run.attempt, 2);
    expect(run.startedAt, 102);
    expect(run.finishedAt, 106);
    expect(run.status, 'needs-review');
    expect(run.result, 'Partial output');
    expect(run.error, 'Notifier cleanup is uncertain');
    expect(run.resultTruncated, isTrue);
    expect(run.needsAttention, isTrue);
  });
}
