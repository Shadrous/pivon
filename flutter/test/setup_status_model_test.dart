import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/setup_status_model.dart';

void main() {
  test('setup status JSON preserves independent observations and unknowns', () {
    final source = <String, dynamic>{
      'engine_kind': 'omlx',
      'embedding_engine_kind': 'llama_cpp',
      'offline_mode': true,
      'local_chat_ready': true,
      'rag_dependencies_ready': false,
      'inference_runtime': _dependencyJson(
        'inference_runtime',
        'llama-server executable',
        'installed',
        installed: true,
        running: false,
        ready: false,
        path: r'C:\app\llama-server.exe',
      ),
      'inference_model': _dependencyJson(
        'inference_model',
        'Inference model file',
        'installed',
        installed: true,
        running: null,
        ready: true,
        path: r'C:\models\chat.gguf',
      ),
      'cpu_embedding_model': _dependencyJson(
        'cpu_embedding_model',
        'CPU embedding model file',
        'missing',
        installed: false,
        running: null,
        ready: false,
        optional: true,
        path: r'D:\embeddings\nomic.gguf',
      ),
      'cpu_embedding_backend': _dependencyJson(
        'cpu_embedding_backend',
        'CPU embedding backend',
        'stopped',
        installed: true,
        running: false,
        ready: false,
        optional: true,
      ),
      'searxng': _dependencyJson(
        'searxng',
        'Optional SearXNG search',
        'blocked_offline',
        configured: true,
        optional: true,
      ),
      'mcp_config': _dependencyJson(
        'mcp_config',
        'Optional MCP configuration',
        'not_configured',
        optional: true,
      ),
      'mcp_programs': <dynamic>[],
    };

    final model = SetupStatusModel.fromJson(source);
    expect(model.offlineMode, isTrue);
    expect(model.localChatReady, isTrue);
    expect(model.ragDependenciesReady, isFalse);
    expect(model.inferenceModel.running, isNull);
    expect(model.cpuEmbeddingModel.configuredPath, r'D:\embeddings\nomic.gguf');
    expect(model.searxng.state, SetupDependencyState.blockedOffline);
    expect(model.mcpPrograms, isEmpty);
    expect(model.toJson(), source);
    expect(model.engineKind, 'omlx');
    expect(model.embeddingEngineKind, 'llama_cpp');

    // Status JSON from older builds has no engine fields: llama.cpp.
    final legacy = Map<String, dynamic>.from(source)
      ..remove('engine_kind')
      ..remove('embedding_engine_kind');
    final legacyModel = SetupStatusModel.fromJson(legacy);
    expect(legacyModel.engineKind, 'llama_cpp');
    expect(legacyModel.embeddingEngineKind, 'llama_cpp');
  });

  test('setup path selection uses the Rust snake_case contract', () {
    const selection = SetupPathSelectionModel(
      inferenceRuntimePath: r'C:\app\llama-server.exe',
      inferenceModelPath: r'C:\models\chat.gguf',
      cpuEmbeddingModelPath: r'D:\embeddings\nomic.gguf',
    );

    expect(selection.toJson(), {
      'inference_runtime_path': r'C:\app\llama-server.exe',
      'inference_model_path': r'C:\models\chat.gguf',
      'cpu_embedding_model_path': r'D:\embeddings\nomic.gguf',
    });
    expect(
        SetupPathSelectionModel.fromJson(selection.toJson())
            .cpuEmbeddingModelPath,
        r'D:\embeddings\nomic.gguf');
  });

  test('unknown state values remain unknown', () {
    final dependency = SetupDependencyModel.fromJson({
      ..._dependencyJson('future', 'Future service', 'new_state'),
      'ready': null,
    });
    expect(dependency.state, SetupDependencyState.unknown);
    expect(dependency.ready, isNull);
  });

  test('model preset and download status round trip backend JSON', () {
    const preset = SetupModelPreset(
      id: 'nomic_embed_v2_q4_k_m',
      label: 'Nomic Embed v2 Q4_K_M',
      purpose: SetupModelPurpose.embedding,
      filename: 'nomic-embed-text-v2-moe.Q4_K_M.gguf',
      expectedBytes: 1024,
      sha256: 'pinned-digest',
      installed: false,
      installedPath: null,
      selected: false,
      selectedPath: null,
      sourceUrl: 'https://huggingface.co/example/model',
    );
    final presetJson = {
      'id': 'nomic_embed_v2_q4_k_m',
      'label': 'Nomic Embed v2 Q4_K_M',
      'purpose': 'embedding',
      'filename': 'nomic-embed-text-v2-moe.Q4_K_M.gguf',
      'expectedBytes': 1024,
      'sha256': 'pinned-digest',
      'installed': false,
      'installedPath': null,
      'selected': false,
      'selectedPath': null,
      'sourceUrl': 'https://huggingface.co/example/model',
    };
    expect(SetupModelPreset.fromJson(presetJson).toJson(), presetJson);
    expect(preset.purpose, SetupModelPurpose.embedding);

    final statusJson = {
      'operationId': 4,
      'presetId': preset.id,
      'phase': 'downloading',
      'receivedBytes': 512,
      'totalBytes': 1024,
      'selectedPath': null,
      'detail': null,
    };
    final status = SetupModelDownloadStatus.fromJson(statusJson);
    expect(status.phase, SetupModelDownloadPhase.downloading);
    expect(status.phase.isTerminal, isFalse);
    expect(status.toJson(), statusJson);
  });

  test('completed and unknown download phases cannot appear active', () {
    final completed = SetupModelDownloadStatus.fromJson({
      'operationId': 1,
      'presetId': 'gemma4_e2b_q4_k_xl',
      'phase': 'completed',
      'receivedBytes': 100,
      'totalBytes': 100,
      'selectedPath': r'C:\models\gemma.gguf',
      'detail': null,
    });
    final unknown = SetupModelDownloadStatus.fromJson({
      'operationId': 2,
      'presetId': 'future_model',
      'phase': 'future_phase',
      'receivedBytes': 0,
      'totalBytes': null,
      'selectedPath': null,
      'detail': null,
    });

    expect(completed.phase.isTerminal, isTrue);
    expect(unknown.phase, SetupModelDownloadPhase.unknown);
    expect(unknown.phase.isTerminal, isTrue);
  });
}

Map<String, dynamic> _dependencyJson(
  String id,
  String label,
  String state, {
  bool configured = true,
  String? path,
  bool? installed,
  bool? running,
  bool? ready,
  bool optional = false,
  String? detail,
}) =>
    {
      'id': id,
      'label': label,
      'state': state,
      'configured': configured,
      'configured_path': path,
      'installed': installed,
      'running': running,
      'ready': ready,
      'optional': optional,
      'detail': detail,
    };
