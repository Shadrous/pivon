import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/repositories/chat_repository.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/repositories/skills_repository.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/main.dart';
import 'package:piertanova/ui/features/settings/views/settings_dialog.dart';

void main() {
  testWidgets(
      'reconciles Windows registration when a competing Rust config wins',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    const windowChannel = MethodChannel('piertanova/window_control');
    final nativeCalls = <MethodCall>[];
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(windowChannel, (call) async {
      nativeCalls.add(call);
      return null;
    });
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(windowChannel, null);
    });

    final settings = _RacingSettingsRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.settings,
          chatRepository: _FakeChatRepository(),
          settingsRepository: settings,
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final dialog = tester.widget<SettingsDialog>(find.byType(SettingsDialog));
    final previous = settings.savedConfig;
    final candidate = previous.copyWith(
      startWithWindows: true,
      hotkeySummon: 'Ctrl + Alt + Space',
      daemon: previous.daemon.copyWith(
        autostartOnBoot: true,
        startMinimized: true,
      ),
    );
    Object? failure;
    try {
      await dialog.onSave(candidate);
    } catch (error) {
      failure = error;
    }

    expect(failure, isA<StateError>());
    expect(failure.toString(), contains('different saved configuration'));
    expect(settings.saveAttempts, 1);
    expect(settings.registrationCalls, ['true:true', 'true:false']);
    expect(settings.savedConfig.daemon.startMinimized, isFalse);
    expect(settings.savedConfig.daemon.autostartOnBoot, isTrue);
    expect(settings.savedConfig.hotkeySummon, previous.hotkeySummon);
    final registeredModifiers = nativeCalls
        .where((call) => call.method == 'registerGlobalHotkey')
        .map((call) => (call.arguments as Map)['modifiers'])
        .toList();
    expect(
      registeredModifiers,
      [6, 3, 6],
    );
  });
}

class _RacingSettingsRepository extends SettingsRepository {
  PiertanovaConfig savedConfig = const PiertanovaConfig();
  bool registeredAutostart = false;
  int saveAttempts = 0;
  final List<String> registrationCalls = [];

  @override
  PiertanovaConfig getConfig() => savedConfig;

  @override
  Future<void> saveConfig(PiertanovaConfig candidate) async {
    saveAttempts++;
    savedConfig = candidate.copyWith(
      temperature: candidate.temperature + 0.1,
      hotkeySummon: 'Ctrl + Shift + Space',
      daemon: candidate.daemon.copyWith(startMinimized: false),
    );
    throw StateError('another Rust configuration won the save race');
  }

  @override
  Future<void> setAutostartRegistration({
    required bool enabled,
    required bool startMinimized,
  }) async {
    registrationCalls.add('$enabled:$startMinimized');
    registeredAutostart = enabled;
  }

  @override
  Future<bool> isAutostartEnabled() async => registeredAutostart;

  @override
  Future<HardwareProfile> getHardwareProfile() async => const HardwareProfile(
        gpuName: 'fixture',
        vramTotalMb: 4096,
        modelWeightMb: 1000,
        safeContextSteps: [4096, 8192],
        safeLimit: 8192,
        defaultContext: 4096,
      );

  @override
  Future<SystemStatus> getSystemStatus() async => const SystemStatus(
        isModelLoaded: false,
        activeStreamsCount: 0,
        vramAllocatedMb: null,
        contextTokensUsed: 0,
        isSummarizing: false,
        safeLimitTokens: 8192,
      );

  @override
  RuntimeConfigStatusModel getRuntimeConfigStatus() =>
      const RuntimeConfigStatusModel(
        activeRevision: 0,
        savedRevision: 0,
        activeDataDir: 'data',
        savedDataDir: 'data',
        activeEmbeddingModelFile: 'embed.gguf',
        savedEmbeddingModelFile: 'embed.gguf',
        activeChunkSizeChars: 1000,
        savedChunkSizeChars: 1000,
        activeChunkOverlapChars: 100,
        savedChunkOverlapChars: 100,
        activeInternetEnabled: true,
        savedInternetEnabled: true,
        activeTrustWeight: 0.35,
        savedTrustWeight: 0.35,
        replacementPending: false,
        restartRequired: false,
      );
}

class _FakeChatRepository extends ChatRepository {
  @override
  Future<List<SessionRecord>> listSessions() async => const [];

  @override
  Future<SessionRecord> createSession([String? title]) async =>
      const SessionRecord(
        id: 'session-test',
        title: 'Test session',
        createdAt: 1,
        updatedAt: 1,
      );

  @override
  Future<ContextStats> getContextStats() async => const ContextStats(
        sessionId: 'session-test',
        sessionTitle: 'Test session',
        isSummarizing: false,
        totalContext: 0,
        generationReserve: 0,
        totalBranchMessages: 0,
        skillsTokens: 0,
        assembledTokens: 0,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      );
}

class _FakeSkillsRepository extends SkillsRepository {
  @override
  Future<List<SkillManifest>> scanSkills() async => const [];
}
