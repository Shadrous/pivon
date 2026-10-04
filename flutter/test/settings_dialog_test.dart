import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/services/hotkey_service.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/ui/features/settings/views/settings_dialog.dart';

void main() {
  test('runtime status rejects incomplete bridge payloads', () {
    expect(
      () => RuntimeConfigStatusModel.fromJson(const {}),
      throwsA(isA<FormatException>()),
    );
  });

  testWidgets('failed settings save keeps the draft and allows retry',
      (tester) async {
    final repository = _FakeSettingsRepository();
    var attempts = 0;
    var closeCount = 0;
    await tester.pumpWidget(_settingsApp(
      repository: repository,
      onClose: () => closeCount++,
      onSave: (config) async {
        attempts++;
        if (attempts == 1) throw StateError('configuration is read-only');
        repository.savedConfig = config;
      },
    ));
    await tester.pump();
    await tester.pump();

    await tester.drag(find.byType(ListView).first, const Offset(0, -500));
    await tester.pumpAndSettle();
    await tester.ensureVisible(_internetSwitch());
    await tester.tap(_internetSwitch());
    await tester.pump();
    await tester.tap(find.text('Save & Apply'));
    await tester.pump();
    await tester.pump();

    expect(find.textContaining('Could not save settings'), findsOneWidget);
    expect(closeCount, 0);
    expect(repository.savedConfig.internetEnabled, isTrue);
    expect(
      tester.widget<SwitchListTile>(_internetSwitch()).value,
      isFalse,
    );

    await tester.tap(find.text('Save & Apply'));
    await tester.pump();
    await tester.pump();

    expect(attempts, 2);
    expect(closeCount, 1);
    expect(repository.savedConfig.internetEnabled, isFalse);
    expect(find.textContaining('Could not save settings'), findsNothing);
  });

  testWidgets(
      'external config refresh preserves edited fields and adopts others',
      (tester) async {
    final repository = _FakeSettingsRepository();
    final baseline = PiertanovaConfig();
    PiertanovaConfig? submitted;
    final hotkeys = HotkeyService(windowService: WindowService());
    await tester.pumpWidget(_settingsApp(
      repository: repository,
      config: baseline,
      hotkeyService: hotkeys,
      onSave: (config) async => submitted = config,
    ));

    await tester.tap(find.text('Balanced'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Deep').last);
    await tester.pumpAndSettle();

    final external = baseline.copyWith(contextLength: 8192, thinkingLevel: 1);
    repository.savedConfig = external;
    await tester.pumpWidget(_settingsApp(
      repository: repository,
      config: external,
      hotkeyService: hotkeys,
      onSave: (config) async => submitted = config,
    ));
    await tester.pump();

    expect(
      tester
          .widget<DropdownButton<int>>(
            find.byKey(const ValueKey('thinking-level-dropdown')),
          )
          .value,
      3,
    );
    expect(find.textContaining('Settings changed elsewhere'), findsOneWidget);

    await tester.tap(find.text('Save & Apply'));
    await tester.pump();
    await tester.pump();
    expect(submitted?.thinkingLevel, 3);
    expect(submitted?.contextLength, 8192);
  });

  testWidgets('unavailable GPU profile exposes a real refresh action',
      (tester) async {
    final repository = _FakeSettingsRepository(
      profile: _profile(available: false),
    );
    await tester.pumpWidget(_settingsApp(repository: repository));
    await tester.tap(find.text('HARDWARE & MODEL'));
    await tester.pumpAndSettle();

    expect(find.textContaining('GPU telemetry is unavailable'), findsOneWidget);
    expect(find.text('Retry'), findsOneWidget);
    await tester.tap(find.text('Retry'));
    await tester.pump();
    await tester.pump();
    expect(repository.hardwareRefreshCount, 1);
    expect(find.text('16K Context'), findsOneWidget);
  });

  testWidgets('older status response cannot replace a newer status',
      (tester) async {
    final staleStatus = Completer<SystemStatus>();
    var request = 0;
    final repository = _FakeSettingsRepository(
      statusLoader: () {
        request++;
        return request == 1
            ? staleStatus.future
            : Future.value(_systemStatus(loaded: true));
      },
    );
    await tester.pumpWidget(_settingsApp(repository: repository));
    await tester.pump();
    await tester.pump();
    await tester.tap(find.text('DAEMON & SLEEP'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Poll GPU Memory'));
    await tester.pump();
    await tester.pump();

    expect(find.text('MODEL LOADED'), findsOneWidget);
    staleStatus.complete(_systemStatus(loaded: false));
    await tester.pumpAndSettle();
    expect(find.text('MODEL LOADED'), findsOneWidget);
  });

  testWidgets('restart-required runtime status shows active and saved values',
      (tester) async {
    final repository = _FakeSettingsRepository(
      runtimeStatus: _runtimeStatus(
        activeDataDir: 'data/current',
        savedDataDir: 'data/next',
        restartRequired: true,
        pendingReason: 'Restart is required.',
      ),
    );
    await tester.pumpWidget(_settingsApp(repository: repository));
    await tester.pump();

    expect(find.textContaining('Restart required'), findsOneWidget);
    expect(find.textContaining('active: data/current'), findsOneWidget);
    expect(find.textContaining('saved: data/next'), findsOneWidget);
  });

  testWidgets('unavailable Windows registration status exposes retry',
      (tester) async {
    final repository = _FakeSettingsRepository(autostartLoader: () async {
      throw StateError('registry access failed');
    });
    await tester.pumpWidget(_settingsApp(repository: repository));
    await tester.pump();
    await tester.pump();
    await tester.tap(find.text('Retry'));
    await tester.pump();
    await tester.pump();

    expect(find.textContaining('Windows autostart status unavailable'),
        findsOneWidget);
    expect(repository.autostartRefreshCount, 2);
  });

  testWidgets('summon binding presents saved and active state with retry',
      (tester) async {
    final repository = _FakeSettingsRepository();
    final hotkeys = HotkeyService(windowService: WindowService());
    await tester.pumpWidget(_settingsApp(
      repository: repository,
      hotkeyService: hotkeys,
    ));
    await tester.ensureVisible(find.text('ADVANCED'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('ADVANCED'));
    await tester.pumpAndSettle();

    expect(find.text('Saved binding: Ctrl + Shift + Space'), findsOneWidget);
    expect(find.text('Active binding: unavailable'), findsOneWidget);
    expect(find.text('Retry saved shortcut'), findsOneWidget);
  });
}

Finder _internetSwitch() => find.byKey(const ValueKey('internet-tools-toggle'));

Widget _settingsApp({
  required _FakeSettingsRepository repository,
  PiertanovaConfig? config,
  HotkeyService? hotkeyService,
  Future<void> Function(PiertanovaConfig)? onSave,
  VoidCallback? onClose,
}) =>
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 760,
          height: 560,
          child: SettingsDialog(
            key: const ValueKey('settings-dialog'),
            config: config ?? repository.savedConfig,
            hardwareProfile: repository.profile,
            settingsRepository: repository,
            taskActions: _FakeTaskActions(),
            hotkeyService: hotkeyService,
            onSave: onSave ?? (config) async {},
            onClose: onClose,
            isOverlay: true,
          ),
        ),
      ),
    );

SystemStatus _systemStatus({required bool loaded}) => SystemStatus(
      isModelLoaded: loaded,
      activeStreamsCount: 0,
      vramAllocatedMb: null,
      contextTokensUsed: 0,
      isSummarizing: false,
      safeLimitTokens: 32768,
      isSleeping: false,
      lifecycleState: loaded ? 'ready' : 'unloaded',
    );

HardwareProfile _profile({required bool available}) => HardwareProfile(
      gpuName: available ? 'Test GPU' : 'GPU telemetry unavailable',
      telemetryAvailable: available,
      vramTotalMb: available ? 6144 : 0,
      modelWeightMb: available ? 2500 : 0,
      safeContextSteps: available ? const [4096, 8192, 16384, 32768] : const [],
      safeLimit: available ? 32768 : 0,
      defaultContext: available ? 16384 : 0,
      canOverride: false,
    );

RuntimeConfigStatusModel _runtimeStatus({
  String activeDataDir = 'data',
  String savedDataDir = 'data',
  bool restartRequired = false,
  String? pendingReason,
}) =>
    RuntimeConfigStatusModel(
      activeRevision: 2,
      savedRevision: restartRequired ? 3 : 2,
      activeDataDir: activeDataDir,
      savedDataDir: savedDataDir,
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
      restartRequired: restartRequired,
      pendingReason: pendingReason,
    );

class _FakeSettingsRepository extends SettingsRepository {
  _FakeSettingsRepository({
    this.statusLoader,
    this.autostartLoader,
    HardwareProfile? profile,
    RuntimeConfigStatusModel? runtimeStatus,
  })  : profile = profile ?? _profile(available: true),
        runtimeStatus = runtimeStatus ?? _runtimeStatus();

  PiertanovaConfig savedConfig = const PiertanovaConfig();
  final HardwareProfile profile;
  final RuntimeConfigStatusModel runtimeStatus;
  final Future<SystemStatus> Function()? statusLoader;
  final Future<bool> Function()? autostartLoader;
  int hardwareRefreshCount = 0;
  int autostartRefreshCount = 0;

  @override
  PiertanovaConfig getConfig() => savedConfig;

  @override
  RuntimeConfigStatusModel getRuntimeConfigStatus() => runtimeStatus;

  @override
  Future<HardwareProfile> getHardwareProfile() async {
    hardwareRefreshCount++;
    return _profile(available: true);
  }

  @override
  Future<SystemStatus> getSystemStatus() =>
      statusLoader?.call() ?? Future.value(_systemStatus(loaded: false));

  @override
  Future<VramSnapshotModel> getVramSnapshot() async =>
      const VramSnapshotModel(available: false, errorMessage: 'No GPU sample');

  @override
  Future<bool> isAutostartEnabled() {
    autostartRefreshCount++;
    return autostartLoader?.call() ?? Future.value(false);
  }
}

class _FakeTaskActions implements ScheduledTaskActions {
  @override
  Future<bool> cancelScheduledTask(String taskId) async => true;

  @override
  Future<List<ScheduledTaskModel>> listScheduledTasks() async => const [];

  @override
  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled) async =>
      true;
}
