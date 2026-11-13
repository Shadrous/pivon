import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'data/models/config_model.dart';
import 'data/models/hardware_model.dart';
import 'data/models/session_model.dart';
import 'data/models/source_evidence_model.dart';
import 'data/models/setup_status_model.dart';
import 'data/models/skill_model.dart';
import 'data/models/stream_event.dart';
import 'data/repositories/chat_repository.dart';
import 'data/repositories/settings_repository.dart';
import 'data/repositories/skills_repository.dart';
import 'data/services/hotkey_service.dart';
import 'data/services/window_service.dart';
import 'data/services/rust_bridge_service.dart';
import 'ui/core/theme/app_colors.dart';
import 'ui/core/theme/app_theme.dart';
import 'ui/core/widgets/window_title_bar.dart';
import 'ui/features/overlay/views/docked_view.dart';
import 'ui/features/overlay/views/input_bar_view.dart';
import 'ui/features/overlay/views/working_view.dart';
import 'ui/features/overlay/widgets/quit_task_warning_dialog.dart';
import 'ui/features/settings/views/settings_dialog.dart';
import 'ui/features/setup/views/setup_screen.dart';
import 'ui/features/setup/widgets/engine_selection_card.dart';

void main(List<String> args) {
  WidgetsFlutterBinding.ensureInitialized();
  final isMinimized = args.contains('--minimized');
  runApp(PiertanovaApp(startMinimized: isMinimized));
}

/// Root Application Widget for Piertanova GUI.
class PiertanovaApp extends StatelessWidget {
  final bool startMinimized;
  const PiertanovaApp({super.key, this.startMinimized = false});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Piertanova',
      debugShowCheckedModeBanner: false,
      theme: AppTheme.darkTheme(),
      home: PiertanovaOverlayContainer(startMinimized: startMinimized),
    );
  }
}

/// Presentation state owned by one admitted Rust stream. It remains alive
/// while another session is displayed so callbacks cannot overwrite the
/// foreground transcript.
class _SessionStreamState {
  String prompt;
  String response = '';
  String thought = '';
  final List<Map<String, dynamic>> toolEvents = [];
  ContextStats? contextStats;
  bool isGenerating = true;
  bool isThinking = false;
  bool terminal = false;
  StreamEvent? pendingToolApproval;
  bool isResolvingApproval = false;
  bool? approvalDecision;
  String? approvalError;
  String? terminalStatus;

  _SessionStreamState(this.prompt);

  bool _pendingApprovalMatches(String? toolCallId) {
    final requestId = pendingToolApproval?.requestId;
    if (requestId == null || toolCallId == null) return false;
    final separator = requestId.indexOf(':');
    final approvedCallId =
        separator < 0 ? requestId : requestId.substring(separator + 1);
    return approvedCallId == toolCallId;
  }

  void _clearPendingApproval() {
    pendingToolApproval = null;
    isResolvingApproval = false;
    approvalDecision = null;
    approvalError = null;
  }

  void apply(StreamEvent event) {
    if (terminal) return;
    switch (event.type) {
      case StreamEventType.token:
        isThinking = false;
        response += event.delta ?? '';
        break;
      case StreamEventType.thoughtDelta:
        isThinking = true;
        thought += event.delta ?? '';
        break;
      case StreamEventType.toolStarted:
        if (_pendingApprovalMatches(event.toolCallId)) {
          _clearPendingApproval();
        }
        toolEvents.add({
          'tool_call_id': event.toolCallId,
          'tool_name': event.toolName,
          'arguments': event.arguments,
          'output': null,
          'success': null,
          'sources': const <SourceEvidence>[],
        });
        break;
      case StreamEventType.toolFinished:
        final index = event.toolCallId == null
            ? -1
            : toolEvents.lastIndexWhere((tool) =>
                tool['tool_call_id'] == event.toolCallId &&
                tool['output'] == null);
        if (index != -1) {
          toolEvents[index]['output'] = event.output;
          toolEvents[index]['success'] = event.success;
          toolEvents[index]['sources'] = event.sources;
        }
        if (_pendingApprovalMatches(event.toolCallId)) {
          _clearPendingApproval();
        }
        break;
      case StreamEventType.contextUpdate:
        contextStats = event.stats;
        break;
      case StreamEventType.completed:
        isGenerating = false;
        isThinking = false;
        terminal = true;
        terminalStatus = null;
        _clearPendingApproval();
        if (response.trim().isEmpty &&
            (event.fullContent?.trim().isNotEmpty ?? false)) {
          response = event.fullContent!;
        }
        break;
      case StreamEventType.cancelled:
        isGenerating = false;
        isThinking = false;
        terminal = true;
        _clearPendingApproval();
        terminalStatus = response.trim().isEmpty
            ? 'Generation stopped before a response was produced.'
            : 'Generation stopped. The partial response was kept.';
        break;
      case StreamEventType.error:
        isGenerating = false;
        isThinking = false;
        _clearPendingApproval();
        response += '\n\n[Error: ${event.errorMessage}]';
        terminalStatus = 'The stream failed. Any partial response was kept.';
        terminal = true;
        break;
      case StreamEventType.toolApprovalRequired:
        pendingToolApproval = event;
        isResolvingApproval = false;
        approvalDecision = null;
        approvalError = null;
        break;
    }
  }
}

/// Master Three-State Overlay Container managing InputBar, Working, and Docked states.
class PiertanovaOverlayContainer extends StatefulWidget {
  final bool startMinimized;
  final ChatRepository? chatRepository;
  final SettingsRepository? settingsRepository;
  final SkillsRepository? skillsRepository;
  final Future<SetupStatusModel> Function()? setupStatusLoader;
  final Future<SetupStatusModel> Function(SetupPathSelectionModel paths)?
      setupPathsSaver;
  final Future<void> Function()? managedSearxngStarter;
  final Future<void> Function(bool internetEnabled)? managedSearxngReconciler;
  final Future<void> Function()? runtimeShutdown;
  final OverlayMode? initialMode;

  const PiertanovaOverlayContainer({
    super.key,
    this.startMinimized = false,
    this.chatRepository,
    this.settingsRepository,
    this.skillsRepository,
    this.setupStatusLoader,
    this.setupPathsSaver,
    this.managedSearxngStarter,
    this.managedSearxngReconciler,
    this.runtimeShutdown,
    this.initialMode,
  });

  @override
  State<PiertanovaOverlayContainer> createState() =>
      _PiertanovaOverlayContainerState();
}

class _PiertanovaOverlayContainerState
    extends State<PiertanovaOverlayContainer> {
  final WindowService _windowService = WindowService();
  final ValueNotifier<int> _setupStatusRefreshSignal = ValueNotifier(0);
  late final HotkeyService _hotkeyService =
      HotkeyService(windowService: _windowService);
  late final VoidCallback _onGlobalSummon = _handleGlobalSummon;

  void _handleGlobalSummon() {
    if (mounted && !_isQuitting) {
      _handleModeChanged(_windowService.currentMode);
    }
  }

  late final ChatRepository _chatRepo;
  late final SettingsRepository _settingsRepo;
  late final SkillsRepository _skillsRepo;

  PiertanovaConfig _config = const PiertanovaConfig();
  HardwareProfile _hardwareProfile = const HardwareProfile(
    gpuName: 'GPU telemetry unavailable',
    vramTotalMb: 0,
    modelWeightMb: 0,
    safeContextSteps: [],
    safeLimit: 0,
    defaultContext: 0,
  );
  bool _isSleeping = false;

  List<SessionRecord> _sessions = [];
  String _activeSessionId = '';
  final List<Map<String, dynamic>> _messages = [];

  final Map<String, _SessionStreamState> _streamStates = {};
  final Map<String, StreamSubscription<StreamEvent>> _streamSubscriptions = {};
  int _selectionGeneration = 0;
  Future<void> _sessionMutationTail = Future<void>.value();
  bool _hotkeyInitializationPending = false;
  bool _disposeHotkeyServiceAfterInitialization = false;

  String _activePrompt = '';
  String _streamingResponse = '';
  String _thoughtStream = '';
  StreamEvent? _pendingToolApproval;
  bool _isResolvingApproval = false;
  bool? _approvalDecision;
  String? _approvalError;
  String? _terminalStatusMessage;
  final Map<String, String> _terminalStatusBySession = {};
  bool _isGenerating = false;
  bool _isThinking = false;
  final List<Map<String, dynamic>> _toolEvents = [];
  ContextStats _contextStats = const ContextStats(
    sessionId: '',
    sessionTitle: 'Loading session…',
    isSummarizing: false,
    totalContext: 0,
    generationReserve: 0,
    totalBranchMessages: 0,
    skillsTokens: 0,
    assembledTokens: 0,
    injectedMemoryChunks: 0,
    summaryCount: 0,
  );
  List<SkillManifest> _skills = [];
  final Set<String> _skillOperations = <String>{};
  bool _isQuitting = false;
  Future<void> _quickConfigSaveTail = Future<void>.value();
  bool _firstRunSetupRequired = false;
  bool _setupBootstrapFailed = false;
  bool _managedSearxngBootStarted = false;
  SetupStatusModel? _initialSetupStatus;
  Object? _initialSetupError;

  static bool _configsEqual(PiertanovaConfig left, PiertanovaConfig right) =>
      jsonEncode(left.toJson()) == jsonEncode(right.toJson());

  static PiertanovaConfig _mergeConfigChanges(
    PiertanovaConfig baseline,
    PiertanovaConfig requested,
    PiertanovaConfig latest,
  ) {
    final baselineJson = baseline.toJson();
    final requestedJson = requested.toJson();
    final mergedJson = latest.toJson();
    for (final entry in baselineJson.entries) {
      final baseValue = entry.value;
      final requestedValue = requestedJson[entry.key];
      if (baseValue is Map && requestedValue is Map) {
        final nested = Map<String, dynamic>.from(
          mergedJson[entry.key] as Map,
        );
        for (final nestedEntry in baseValue.entries) {
          if (requestedValue[nestedEntry.key] != nestedEntry.value) {
            nested[nestedEntry.key as String] = requestedValue[nestedEntry.key];
          }
        }
        mergedJson[entry.key] = nested;
      } else if (requestedValue != baseValue) {
        mergedJson[entry.key] = requestedValue;
      }
    }
    return PiertanovaConfig.fromJson(mergedJson);
  }

  Future<void> _saveQuickConfig(PiertanovaConfig requested) async {
    final baseline = _config;
    final operation = _quickConfigSaveTail.then((_) async {
      if (!mounted) return;
      final candidate = _mergeConfigChanges(baseline, requested, _config);
      try {
        final internetWasEnabled = _settingsRepo.getConfig().internetEnabled;
        await _settingsRepo.saveConfig(candidate);
        if (mounted) setState(() => _config = candidate);
        if (internetWasEnabled != candidate.internetEnabled) {
          await _reconcileManagedSearxng(candidate.internetEnabled);
        }
      } catch (error) {
        PiertanovaConfig? persisted;
        try {
          persisted = _settingsRepo.getConfig();
        } catch (_) {
          // Report the unavailable readback with the save failure below.
        }
        final persistedCandidate =
            persisted != null && _configsEqual(persisted, candidate);
        if (persistedCandidate && mounted) {
          setState(() => _config = persisted!);
        }
        if (mounted) {
          ScaffoldMessenger.of(context).showSnackBar(
            SnackBar(
              content: Text(persistedCandidate
                  ? 'Quick setting saved, but a runtime apply step failed: $error'
                  : 'Could not save quick setting: $error'),
              backgroundColor: AppColors.danger,
            ),
          );
        }
      }
    });
    _quickConfigSaveTail = operation.catchError((_) {});
    await operation;
  }

  Future<void> _saveSettings(PiertanovaConfig candidate) async {
    await _quickConfigSaveTail;
    if (!mounted) throw StateError('The application is closing.');
    final previousConfig = _settingsRepo.getConfig();
    final previousAutostart = await _settingsRepo.isAutostartEnabled();
    final previousActiveSummon =
        _hotkeyService.activeSummonHotkey ?? _hotkeyService.savedSummonHotkey;
    var hotkeyAttempted = false;
    var registrationAttempted = false;
    var rustSaveAttempted = false;
    try {
      if (candidate.hotkeySummon != previousConfig.hotkeySummon) {
        hotkeyAttempted = true;
        await _hotkeyService.rebindSummon(candidate.hotkeySummon);
      }

      final requestedAutostart =
          candidate.startWithWindows || candidate.daemon.autostartOnBoot;
      final registryChanged = requestedAutostart != previousAutostart ||
          candidate.daemon.startMinimized !=
              previousConfig.daemon.startMinimized;
      if (registryChanged) {
        registrationAttempted = true;
        await _settingsRepo.setAutostartRegistration(
          enabled: requestedAutostart,
          startMinimized: candidate.daemon.startMinimized,
        );
      }

      rustSaveAttempted = true;
      await _settingsRepo.saveConfig(candidate);
      _hotkeyService.setSavedSummon(candidate.hotkeySummon);
      if (mounted) setState(() => _config = candidate);
      if (previousConfig.internetEnabled != candidate.internetEnabled) {
        await _reconcileManagedSearxng(candidate.internetEnabled);
      }
    } catch (error) {
      PiertanovaConfig? persisted;
      Object? readbackError;
      try {
        persisted = _settingsRepo.getConfig();
      } catch (failure) {
        readbackError = failure;
      }

      if (rustSaveAttempted &&
          persisted != null &&
          _configsEqual(persisted, candidate)) {
        _hotkeyService.setSavedSummon(persisted.hotkeySummon);
        if (mounted) setState(() => _config = persisted!);
        throw StateError(
          'Rust saved the settings, but a runtime or Windows apply step did not finish: $error',
        );
      }

      if (persisted != null &&
          !_configsEqual(persisted, previousConfig) &&
          !_configsEqual(persisted, candidate)) {
        final reconciliationErrors = <String>[];
        try {
          await _hotkeyService.rebindSummon(persisted.hotkeySummon);
        } catch (failure) {
          reconciliationErrors.add('summon shortcut: $failure');
        }
        _hotkeyService.setSavedSummon(persisted.hotkeySummon);
        try {
          final enabled = await _settingsRepo.isAutostartEnabled();
          final expected =
              persisted.startWithWindows || persisted.daemon.autostartOnBoot;
          if (registrationAttempted ||
              enabled != expected ||
              persisted.daemon.startMinimized !=
                  previousConfig.daemon.startMinimized) {
            await _settingsRepo.setAutostartRegistration(
              enabled: expected,
              startMinimized: persisted.daemon.startMinimized,
            );
          }
        } catch (failure) {
          reconciliationErrors.add('Windows startup registration: $failure');
        }
        if (mounted) setState(() => _config = persisted!);
        final reconciled = reconciliationErrors.isEmpty
            ? ''
            : ' Reconciliation errors: ${reconciliationErrors.join('; ')}.';
        throw StateError(
          'Rust now contains a different saved configuration; the latest values were reloaded. The requested save could not be confirmed: $error.$reconciled',
        );
      }

      final rollbackErrors = <String>[];
      if (registrationAttempted) {
        try {
          await _settingsRepo.setAutostartRegistration(
            enabled: previousAutostart,
            startMinimized: previousConfig.daemon.startMinimized,
          );
        } catch (failure) {
          rollbackErrors.add('Windows startup registration: $failure');
        }
      }
      if (hotkeyAttempted) {
        try {
          await _hotkeyService.rebindSummon(previousActiveSummon);
        } catch (failure) {
          rollbackErrors.add('summon shortcut: $failure');
        }
      }
      final rollbackNote = rollbackErrors.isEmpty
          ? ''
          : ' Rollback could not be confirmed for ${rollbackErrors.join('; ')}.';
      final minimizedNote = registrationAttempted
          ? ' The prior start-minimized registry value is unavailable; rollback used the saved preference.'
          : '';
      if (persisted != null && _configsEqual(persisted, candidate)) {
        throw StateError(
          'The configuration values were already saved, but an external apply step failed: $error.$rollbackNote$minimizedNote',
        );
      }
      if (persisted != null && _configsEqual(persisted, previousConfig)) {
        throw StateError(
          'Settings were not saved: $error.$rollbackNote$minimizedNote',
        );
      }
      throw StateError(
        'Could not confirm whether Rust saved the settings: $error${readbackError == null ? '' : ' Readback failed: $readbackError.'}$rollbackNote$minimizedNote',
      );
    }
  }

  @override
  void initState() {
    super.initState();
    _chatRepo = widget.chatRepository ?? ChatRepository();
    _settingsRepo = widget.settingsRepository ?? SettingsRepository();
    _skillsRepo = widget.skillsRepository ?? SkillsRepository();
    if (widget.initialMode != null) {
      _windowService.setMode(widget.initialMode!);
    }
    _windowService.onQuitRequested = _handleQuitRequest;
    _windowService.onTrayShow = () {
      _windowService.show();
      _handleModeChanged(_windowService.currentMode);
    };
    _windowService.onGlobalSummon = _onGlobalSummon;
    _loadInitialData();
  }

  @override
  void dispose() {
    final activeStreamId = _chatRepo.activeStreamId;
    if (activeStreamId != null) {
      unawaited(_chatRepo.cancelStream(activeStreamId).catchError((_) {}));
    }
    for (final subscription in _streamSubscriptions.values) {
      unawaited(subscription.cancel());
    }
    if (identical(_windowService.onGlobalSummon, _onGlobalSummon)) {
      _windowService.onGlobalSummon = null;
    }
    if (_hotkeyInitializationPending) {
      _disposeHotkeyServiceAfterInitialization = true;
    } else {
      _hotkeyService.dispose();
    }
    _setupStatusRefreshSignal.dispose();
    super.dispose();
  }

  void _handleCloseToTray() {
    _windowService.hide();
  }

  Future<void> _shutdownAndClose() async {
    try {
      final statusBeforeQuit = await _settingsRepo.getSystemStatus();
      if (statusBeforeQuit.isModelLoaded) {
        await _settingsRepo.triggerSleep();
        final statusAfterQuit = await _settingsRepo.getSystemStatus();
        if (statusAfterQuit.isModelLoaded && !statusAfterQuit.isSleeping) {
          throw StateError(
              'the model is still loaded after the unload request');
        }
      }
      final shutdownRuntime =
          widget.runtimeShutdown ?? RustBridgeService().shutdownRuntime;
      await shutdownRuntime();
      await _windowService.forceClose();
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not unload the model before quitting: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    }
  }

  Future<void> _handleQuitRequest() async {
    if (_isQuitting) return;
    _isQuitting = true;
    try {
      final activeAgentTasks = await _settingsRepo.getActiveAgentTasks();
      if (!mounted) return;

      if (activeAgentTasks.isNotEmpty) {
        final prevMode = _windowService.currentMode;
        if (prevMode == OverlayMode.inputBar) {
          try {
            await _windowService.latchWindow('settings',
                width: 560, height: 480);
          } catch (glideError) {
            debugPrint(
                'Animated glide failed ($glideError), executing immediate fallback snap.');
            try {
              await _windowService.latchWindow('settings',
                  width: 560, height: 480, immediate: true);
            } catch (snapError) {
              debugPrint(
                  'Fallback snap failed ($snapError), proceeding with dialog.');
            }
          }
        }

        if (!mounted) return;

        await showDialog(
          context: context,
          barrierDismissible: false,
          builder: (ctx) => QuitTaskWarningDialog(
            activeTasks: activeAgentTasks,
            onKeepRunning: () {
              _windowService.hide();
              _windowService.setMode(prevMode);
              _windowService.latchWindow(
                prevMode == OverlayMode.inputBar ? 'center' : 'docked',
                immediate: true,
              );
            },
            onQuitConfirmedAsync: _shutdownAndClose,
          ),
        );
      } else {
        await _shutdownAndClose();
      }
    } finally {
      _isQuitting = false;
    }
  }

  Future<void> _loadInitialData() async {
    if (widget.chatRepository == null) {
      try {
        await RustBridgeService().initialize();
      } catch (error) {
        if (mounted) {
          debugPrint('Rust bridge initialization failed: $error');
          setState(() {
            _setupBootstrapFailed = true;
            _firstRunSetupRequired = true;
            _initialSetupError = error;
          });
          _handleModeChanged(OverlayMode.docked);
        }
        return;
      }
      if (!RustBridgeService().isInitialized) return;
    }
    if (widget.chatRepository == null || widget.managedSearxngStarter != null) {
      _startManagedSearxngOnce();
    }
    _setupBootstrapFailed = false;
    _config = _settingsRepo.getConfig();
    if (widget.chatRepository == null || widget.setupStatusLoader != null) {
      await _checkInitialSetupStatus();
    }
    _hotkeyInitializationPending = true;
    unawaited(_hotkeyService.initializeSummon(_config.hotkeySummon).then<void>(
      (_) => _finishHotkeyInitialization(),
      onError: (Object error, StackTrace stackTrace) {
        debugPrint('Saved summon shortcut is not active: $error');
        _finishHotkeyInitialization();
      },
    ));
    _hardwareProfile = await _settingsRepo.getHardwareProfile();
    final runtimeStatus = await _settingsRepo.getSystemStatus();
    _isSleeping = runtimeStatus.isSleeping;
    _sessions = await _chatRepo.listSessions();
    // Every process boot starts a clean conversation. Persisted sessions stay
    // available in Docked view, where selecting one switches both the visible
    // transcript and Rust's active inference branch together.
    final session = await _chatRepo.createSession('New conversation');
    _sessions = [
      session,
      ..._sessions.where((existing) => existing.id != session.id),
    ];
    _activeSessionId = session.id;
    _messages.clear();
    _contextStats = await _chatRepo.getContextStats();
    _skills = await _skillsRepo.scanSkills();
    if (widget.startMinimized) {
      _windowService.minimize();
    }
    setState(() {});
  }

  void _startManagedSearxngOnce() {
    if (_managedSearxngBootStarted) return;
    _managedSearxngBootStarted = true;
    unawaited(_startManagedSearxng());
  }

  Future<void> _startManagedSearxng() async {
    try {
      final starter = widget.managedSearxngStarter;
      if (starter != null) {
        await starter();
      } else {
        await RustBridgeService().startSearxng();
      }
    } catch (error) {
      // Optional search startup must not prevent local chat from opening.
      debugPrint('Managed SearXNG did not start: $error');
    } finally {
      if (mounted) _setupStatusRefreshSignal.value++;
    }
  }

  Future<void> _reconcileManagedSearxng(bool internetEnabled) async {
    try {
      final reconcile = widget.managedSearxngReconciler;
      if (reconcile != null) {
        await reconcile(internetEnabled);
      } else {
        final status = await RustBridgeService().reconcileSearxng();
        if (status.state == 'failed') {
          debugPrint('Managed SearXNG reconciliation failed: ${status.detail}');
        }
      }
    } catch (error) {
      // Search failures must not undo a saved internet policy or block chat.
      debugPrint('Could not reconcile managed SearXNG: $error');
    } finally {
      if (mounted) _setupStatusRefreshSignal.value++;
    }
  }

  Future<SetupStatusModel> _requestSetupStatus() async {
    final loader = widget.setupStatusLoader;
    if (loader != null) return loader();
    final bridge = RustBridgeService();
    await bridge.initialize();
    return bridge.getSetupStatus();
  }

  Future<SetupStatusModel> _saveSetupPaths(
      SetupPathSelectionModel paths) async {
    final saver = widget.setupPathsSaver;
    final bridge = RustBridgeService();
    final status =
        saver != null ? await saver(paths) : await bridge.saveSetupPaths(paths);
    final savedConfig = _settingsRepo.getConfig();
    final completedFirstRun = _firstRunSetupRequired && status.localChatReady;
    if (mounted) {
      setState(() {
        _initialSetupStatus = status;
        _initialSetupError = null;
        _config = savedConfig;
        if (completedFirstRun) _firstRunSetupRequired = false;
      });
    }
    if (completedFirstRun &&
        _windowService.currentMode != OverlayMode.settings) {
      _handleModeChanged(OverlayMode.inputBar);
    }
    return status;
  }

  Future<SetupStatusModel> _refreshSetupStatus() async {
    if (_setupBootstrapFailed && widget.chatRepository == null) {
      await RustBridgeService().initialize();
      await _loadInitialData();
      if (_setupBootstrapFailed) {
        throw _initialSetupError ??
            StateError('Rust setup services are still unavailable.');
      }
      final recoveredStatus = _initialSetupStatus;
      if (recoveredStatus != null) return recoveredStatus;
      return _requestSetupStatus();
    }

    final status = await _requestSetupStatus();
    final completedFirstRun = _firstRunSetupRequired && status.localChatReady;
    if (mounted) {
      setState(() {
        _initialSetupStatus = status;
        _initialSetupError = null;
        if (completedFirstRun) _firstRunSetupRequired = false;
      });
    }
    if (completedFirstRun &&
        _windowService.currentMode != OverlayMode.settings) {
      _handleModeChanged(OverlayMode.inputBar);
    }
    return status;
  }

  Future<List<SetupModelPreset>> _listModelPresets() async =>
      RustBridgeService().listModelPresets();

  static final _engineSetupCallbacks = EngineSetupCallbacks(
    load: () => RustBridgeService().getEngineSetup(),
    save: (selection) => RustBridgeService().saveEngineSelection(selection),
    startInstall: (engine) => RustBridgeService().startEngineInstall(engine),
    pollInstall: (id) => RustBridgeService().getEngineInstallStatus(id),
    cancelInstall: (id) => RustBridgeService().cancelEngineInstall(id),
  );

  Future<SetupModelDownloadStatus> _startModelDownload(String presetId) =>
      RustBridgeService().startModelDownload(presetId);

  Future<SetupModelDownloadStatus> _pollModelDownload(int operationId) async {
    final status =
        await RustBridgeService().getModelDownloadStatus(operationId);
    if (status.phase == SetupModelDownloadPhase.completed && mounted) {
      setState(() => _config = _settingsRepo.getConfig());
    }
    return status;
  }

  Future<SetupModelDownloadStatus> _cancelModelDownload(int operationId) =>
      RustBridgeService().cancelModelDownload(operationId);

  Future<void> _checkInitialSetupStatus() async {
    try {
      final status = await _requestSetupStatus();
      if (!mounted) return;
      _initialSetupStatus = status;
      _initialSetupError = null;
      if (status.localChatReady) {
        if (_firstRunSetupRequired) {
          setState(() => _firstRunSetupRequired = false);
        }
        return;
      }
      setState(() => _firstRunSetupRequired = true);
      _handleModeChanged(OverlayMode.docked);
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _firstRunSetupRequired = true;
        _initialSetupError = error;
      });
      _handleModeChanged(OverlayMode.docked);
    }
  }

  void _openOfficialSetupLink(Uri uri) {
    if (!isOfficialSetupLink(uri)) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
            content: Text('This setup link is not on the official list.')),
      );
      return;
    }
    unawaited(_launchOfficialSetupLink(uri));
  }

  Future<void> _launchOfficialSetupLink(Uri uri) async {
    try {
      await Process.start(
        'rundll32.exe',
        ['url.dll,FileProtocolHandler', uri.toString()],
      );
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('Could not open the setup link: $error')),
        );
      }
    }
  }

  SetupScreen _setupScreen({bool firstRun = false}) => SetupScreen(
        key: ValueKey(firstRun ? 'first-run-setup' : 'settings-setup'),
        statusRefreshSignal: _setupStatusRefreshSignal,
        onRefresh: _refreshSetupStatus,
        onSavePaths: _saveSetupPaths,
        onListModelPresets:
            widget.chatRepository == null ? _listModelPresets : null,
        onStartModelDownload:
            widget.chatRepository == null ? _startModelDownload : null,
        onPollModelDownload:
            widget.chatRepository == null ? _pollModelDownload : null,
        onCancelModelDownload:
            widget.chatRepository == null ? _cancelModelDownload : null,
        onOpenOfficialLink: _openOfficialSetupLink,
        engineCallbacks:
            widget.chatRepository == null ? _engineSetupCallbacks : null,
        initialStatus: firstRun ? _initialSetupStatus : null,
        initialError: firstRun ? _initialSetupError : null,
      );

  void _finishHotkeyInitialization() {
    _hotkeyInitializationPending = false;
    if (_disposeHotkeyServiceAfterInitialization) {
      _hotkeyService.dispose();
    }
  }

  Future<void> _loadSessionMessages(
    String sessionId, {
    required int generation,
  }) async {
    final persisted = await _chatRepo.getSessionMessages(sessionId);
    if (!mounted ||
        _activeSessionId != sessionId ||
        _selectionGeneration != generation) {
      return;
    }
    setState(() {
      _messages
        ..clear()
        ..addAll(persisted.map((message) => {
              'id': message.id,
              'role': message.role,
              'content': message.content ?? '',
              if (message.name != null) 'name': message.name,
              if (message.toolCallId != null)
                'tool_call_id': message.toolCallId,
              if (message.toolCallsJson != null)
                'tool_calls_json': message.toolCallsJson,
              if (message.sourcesJson != null)
                'sources_json': message.sourcesJson,
            }));
    });
  }

  Future<void> _loadSkills() async {
    final skills = await _skillsRepo.scanSkills();
    if (mounted) {
      setState(() => _skills = skills);
    }
  }

  void _restoreStreamState(String sessionId) {
    final state = _streamStates[sessionId];
    _terminalStatusMessage = _terminalStatusBySession[sessionId];
    if (state == null || state.terminal) {
      _activePrompt = '';
      _streamingResponse = '';
      _thoughtStream = '';
      _toolEvents.clear();
      _pendingToolApproval = null;
      _isResolvingApproval = false;
      _approvalDecision = null;
      _approvalError = null;
      _isGenerating = false;
      _isThinking = false;
      if (state?.terminal == true) _streamStates.remove(sessionId);
      return;
    }

    _activePrompt = state.prompt;
    _streamingResponse = state.response;
    _thoughtStream = state.thought;
    _toolEvents
      ..clear()
      ..addAll(
          state.toolEvents.map((event) => Map<String, dynamic>.from(event)));
    _pendingToolApproval = state.pendingToolApproval;
    _isResolvingApproval = state.isResolvingApproval;
    _approvalDecision = state.approvalDecision;
    _approvalError = state.approvalError;
    _isGenerating = state.isGenerating;
    _isThinking = state.isThinking;
    if (state.contextStats != null) _contextStats = state.contextStats!;
  }

  bool _hasRunningStream() =>
      _streamStates.values.any((state) => state.isGenerating);

  void _selectSession(String sessionId) {
    final generation = ++_selectionGeneration;
    setState(() {
      _activeSessionId = sessionId;
      _messages.clear();
      _restoreStreamState(sessionId);
    });

    // Session mutations are ordered so delayed switch completions cannot make
    // Rust's active foreground pointer disagree with the latest UI request.
    final operation = _sessionMutationTail.then((_) async {
      await _chatRepo.switchSession(sessionId);
      if (!mounted || generation != _selectionGeneration) return;
      await _loadSessionMessages(sessionId, generation: generation);
      if (!mounted || generation != _selectionGeneration) return;
      final stats = await _chatRepo.getContextStats();
      if (mounted &&
          _activeSessionId == sessionId &&
          generation == _selectionGeneration) {
        setState(() => _contextStats = stats);
      }
    });
    _sessionMutationTail = operation.catchError((error) {
      if (mounted && generation == _selectionGeneration) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not select session: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    });
  }

  void _createSession() {
    final generation = ++_selectionGeneration;
    final operation = _sessionMutationTail.then((_) async {
      final newSession = await _chatRepo.createSession();
      if (!mounted) return;
      setState(() {
        _sessions = [
          newSession,
          ..._sessions.where((session) => session.id != newSession.id),
        ];
      });
      if (generation != _selectionGeneration) return;
      setState(() {
        _activeSessionId = newSession.id;
        _messages.clear();
        _restoreStreamState(newSession.id);
      });
      final stats = await _chatRepo.getContextStats();
      if (mounted && generation == _selectionGeneration) {
        setState(() => _contextStats = stats);
      }
    });
    _sessionMutationTail = operation.catchError((error) {
      if (mounted && generation == _selectionGeneration) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not create session: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    });
  }

  Future<void> _renameSession(String sessionId, String title) {
    final operation = _sessionMutationTail.then((_) async {
      final renamed = await _chatRepo.renameSession(sessionId, title);
      if (!mounted) return;
      setState(() {
        _sessions = _sessions
            .map((session) => session.id == renamed.id ? renamed : session)
            .toList();
      });
    });
    final handled = operation.catchError((error) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not rename session: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    });
    _sessionMutationTail = handled;
    return handled;
  }

  Future<void> _deleteSession(String sessionId, String confirmation) {
    final requestedGeneration = _selectionGeneration;
    final operation = _sessionMutationTail.then((_) async {
      final deletion = await _chatRepo.deleteSession(sessionId, confirmation);
      if (!mounted) return;

      final persistedSessions = await _chatRepo.listSessions();
      if (!mounted) return;
      var replacementId = deletion.replacementActiveSessionId;
      if (replacementId != null &&
          !persistedSessions.any((session) => session.id == replacementId)) {
        replacementId =
            persistedSessions.isEmpty ? null : persistedSessions.first.id;
        if (replacementId != null) {
          await _chatRepo.switchSession(replacementId);
        }
      }

      _streamStates.remove(deletion.deletedSessionId);
      _streamSubscriptions.remove(deletion.deletedSessionId)?.cancel();
      _terminalStatusBySession.remove(deletion.deletedSessionId);
      setState(() => _sessions = persistedSessions);
      if (requestedGeneration == _selectionGeneration ||
          _activeSessionId == deletion.deletedSessionId) {
        final generation = ++_selectionGeneration;
        setState(() {
          _activeSessionId = replacementId ?? '';
          _messages.clear();
          _restoreStreamState(_activeSessionId);
          if (replacementId == null) {
            _contextStats = const ContextStats(
              sessionId: '',
              sessionTitle: 'No active session',
              isSummarizing: false,
              totalContext: 0,
              generationReserve: 0,
              totalBranchMessages: 0,
              assembledTokens: 0,
              injectedMemoryChunks: 0,
              summaryCount: 0,
            );
          }
        });

        if (replacementId != null) {
          await _loadSessionMessages(replacementId, generation: generation);
          if (!mounted || generation != _selectionGeneration) return;
          final stats = await _chatRepo.getContextStats();
          if (mounted && generation == _selectionGeneration) {
            setState(() => _contextStats = stats);
          }
        }
      }

      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            'Deleted session and its history: ${deletion.deletedMessageCount} messages, '
            '${deletion.deletedSummaryCount} summaries, ${deletion.deletedMemoryCount} session memories.',
          ),
        ),
      );
    });
    final handled = operation.catchError((error) {
      if (mounted && requestedGeneration == _selectionGeneration) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not delete session: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    });
    _sessionMutationTail = handled;
    return handled;
  }

  Future<void> _branchFromMessage(String messageId) {
    final sourceSessionId = _activeSessionId;
    final requestedGeneration = _selectionGeneration;
    final operation = _sessionMutationTail.then((_) async {
      if (!mounted || requestedGeneration != _selectionGeneration) return;
      await _chatRepo.switchSession(sourceSessionId);
      if (!mounted || requestedGeneration != _selectionGeneration) return;
      final branch = await _chatRepo.branchSession(messageId);
      if (!mounted) return;

      setState(() {
        _sessions = [
          branch,
          ..._sessions.where((session) => session.id != branch.id),
        ];
      });
      if (requestedGeneration != _selectionGeneration) return;
      final generation = ++_selectionGeneration;
      setState(() {
        _activeSessionId = branch.id;
        _messages.clear();
        _restoreStreamState(branch.id);
      });
      await _loadSessionMessages(branch.id, generation: generation);
      if (!mounted || generation != _selectionGeneration) return;
      final stats = await _chatRepo.getContextStats();
      if (mounted && generation == _selectionGeneration) {
        setState(() => _contextStats = stats);
      }
    });
    final handled = operation.catchError((error) {
      if (mounted && requestedGeneration == _selectionGeneration) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Could not branch this conversation: $error'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    });
    _sessionMutationTail = handled;
    return handled;
  }

  Future<void> _toggleSleep() async {
    try {
      final wasSleeping = _isSleeping;
      final ms = wasSleeping
          ? await _settingsRepo.triggerWake()
          : await _settingsRepo.triggerSleep();
      final status = await _settingsRepo.getSystemStatus();
      if (!mounted) return;

      setState(() => _isSleeping = status.isSleeping);
      final message = status.isSleeping
          ? 'Model unloaded in $ms ms (system VRAM telemetry is sampled separately)'
          : 'Model resumed in $ms ms (ready state confirmed)';
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(message),
          duration: const Duration(seconds: 2),
          backgroundColor: AppColors.surfaceElevated,
        ),
      );
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text('Model transition failed: $error'),
          duration: const Duration(seconds: 3),
          backgroundColor: AppColors.danger,
        ),
      );
    }
  }

  bool _handlePromptSubmit(String prompt) {
    if (_activeSessionId.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('Create or select a session first.')),
      );
      return false;
    }
    if (_hasRunningStream()) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text(
              'A foreground response is still running. Your draft was not sent.'),
          duration: Duration(seconds: 2),
        ),
      );
      return false;
    }

    final streamSessionId = _activeSessionId;
    final streamState = _SessionStreamState(prompt);
    _terminalStatusBySession.remove(streamSessionId);
    _streamStates[streamSessionId] = streamState;
    setState(() {
      _restoreStreamState(streamSessionId);
      _isGenerating = true;
      _isThinking = !_config.disableThinking;
      _toolEvents.clear();
      if (_windowService.currentMode == OverlayMode.inputBar) {
        if (_config.latchPosition != 'never') {
          _windowService.latchWindow(_config.latchPosition, width: 460);
        }
        _windowService.setMode(OverlayMode.working);
      }
    });

    final subscription = _chatRepo
        .streamChat(
      prompt,
      sessionId: _activeSessionId,
      enableThinking: !_config.disableThinking,
      thinkingLevel: _config.thinkingLevel,
      enableInternet: _config.internetEnabled,
    )
        .listen(
      (event) {
        if (!mounted) return;
        streamState.apply(event);
        final belongsToDisplayedSession = _activeSessionId == streamSessionId;
        final isTerminal = event.type == StreamEventType.completed ||
            event.type == StreamEventType.cancelled ||
            event.type == StreamEventType.error;
        if (isTerminal) {
          _streamSubscriptions.remove(streamSessionId);
        }
        setState(() {
          if (belongsToDisplayedSession) {
            if (isTerminal) {
              _commitTerminalStream(streamSessionId, streamState);
            } else {
              _restoreStreamState(streamSessionId);
            }
          }
        });
        if (event.type == StreamEventType.completed &&
            belongsToDisplayedSession) {
          unawaited(_reloadCompletedSession(streamSessionId));
        }
      },
      onError: (err) {
        if (!mounted) return;
        if (streamState.terminal) return;
        streamState.isGenerating = false;
        streamState.isThinking = false;
        streamState.response += '\n\n[Stream Error: $err]';
        streamState.terminalStatus =
            'The stream failed. Any partial response was kept.';
        streamState._clearPendingApproval();
        streamState.terminal = true;
        _streamSubscriptions.remove(streamSessionId);
        if (_activeSessionId == streamSessionId) {
          setState(() => _commitTerminalStream(streamSessionId, streamState));
        }
      },
      onDone: () {
        _streamSubscriptions.remove(streamSessionId);
        if (!mounted || streamState.terminal || !streamState.isGenerating) {
          return;
        }
        streamState.isGenerating = false;
        streamState.isThinking = false;
        streamState.response += '\n\n[Stream closed before completion]';
        streamState.terminalStatus =
            'The stream closed early. Any partial response was kept.';
        streamState._clearPendingApproval();
        streamState.terminal = true;
        if (_activeSessionId == streamSessionId) {
          setState(() => _commitTerminalStream(streamSessionId, streamState));
        }
      },
    );
    _streamSubscriptions[streamSessionId] = subscription;
    return true;
  }

  void _commitTerminalStream(
    String sessionId,
    _SessionStreamState state,
  ) {
    if (state.terminalStatus == null) {
      _terminalStatusBySession.remove(sessionId);
    } else {
      _terminalStatusBySession[sessionId] = state.terminalStatus!;
    }
    _messages.add({'role': 'user', 'content': state.prompt});
    final responseContent = state.response.trim();
    if (responseContent.isNotEmpty) {
      _messages.add({
        'role': 'assistant',
        'content': responseContent,
        if (state.thought.trim().isNotEmpty &&
            state.thought.trim() != responseContent)
          'thought': state.thought.trim(),
        if (state.toolEvents.isNotEmpty)
          'tools': List<Map<String, dynamic>>.from(state.toolEvents),
      });
    }
    _streamStates.remove(sessionId);
    _restoreStreamState(sessionId);
    if (state.contextStats != null) _contextStats = state.contextStats!;
  }

  Future<void> _resolveToolApproval(String sessionId, bool approved) async {
    final state = _streamStates[sessionId];
    final requestId = state?.pendingToolApproval?.requestId;
    if (state == null ||
        requestId == null ||
        requestId.trim().isEmpty ||
        state.isResolvingApproval ||
        state.terminal) {
      return;
    }

    state.isResolvingApproval = true;
    state.approvalError = null;
    if (_activeSessionId == sessionId) {
      setState(() => _restoreStreamState(sessionId));
    }

    try {
      await _chatRepo.approveTool(requestId, approved);
    } catch (error) {
      if (!mounted || !identical(_streamStates[sessionId], state)) return;
      state.isResolvingApproval = false;
      state.approvalError = error.toString();
      if (_activeSessionId == sessionId) {
        setState(() => _restoreStreamState(sessionId));
      }
      return;
    }

    if (!mounted ||
        !identical(_streamStates[sessionId], state) ||
        state.pendingToolApproval?.requestId != requestId) {
      return;
    }
    state.isResolvingApproval = false;
    state.approvalDecision = approved;
    state.approvalError = null;
    if (_activeSessionId == sessionId) {
      setState(() => _restoreStreamState(sessionId));
    }
  }

  Future<void> _reloadCompletedSession(String sessionId) async {
    final generation = _selectionGeneration;
    final recentAssistant = _messages
        .where((message) => message['role'] == 'assistant')
        .toList(growable: false);
    final persisted = await _chatRepo.getSessionMessages(sessionId);
    if (!mounted ||
        _activeSessionId != sessionId ||
        _selectionGeneration != generation) {
      return;
    }
    final loadedMessages = persisted
        .map((message) => <String, dynamic>{
              'id': message.id,
              'role': message.role,
              'content': message.content ?? '',
              if (message.name != null) 'name': message.name,
              if (message.toolCallId != null)
                'tool_call_id': message.toolCallId,
              if (message.toolCallsJson != null)
                'tool_calls_json': message.toolCallsJson,
              if (message.sourcesJson != null)
                'sources_json': message.sourcesJson,
            })
        .toList();
    for (var index = loadedMessages.length - 1; index >= 0; index--) {
      final loaded = loadedMessages[index];
      if (loaded['role'] != 'assistant') continue;
      for (final recent in recentAssistant.reversed) {
        if (recent['content'] == loaded['content'] &&
            recent['thought'] is String) {
          loaded['thought'] = recent['thought'];
          break;
        }
      }
      break;
    }
    setState(() => _messages
      ..clear()
      ..addAll(loadedMessages));
    final stats = await _chatRepo.getContextStats();
    if (mounted &&
        _activeSessionId == sessionId &&
        _selectionGeneration == generation) {
      setState(() => _contextStats = stats);
    }
  }

  OverlayMode _prevModeBeforeSettings = OverlayMode.inputBar;

  void _handleModeChanged(OverlayMode mode) {
    if (_isQuitting) return;
    if (_firstRunSetupRequired &&
        mode != OverlayMode.docked &&
        mode != OverlayMode.settings) {
      return;
    }
    if (mode == OverlayMode.inputBar) {
      _windowService.latchWindow('center', width: 660, height: 82);
    } else if (mode == OverlayMode.working) {
      _windowService.latchWindow(
          _config.latchPosition == 'never' ? 'center' : _config.latchPosition,
          width: 440);
    } else if (mode == OverlayMode.docked) {
      _windowService.latchWindow('docked', width: 1240, height: 820);
    } else if (mode == OverlayMode.settings) {
      _windowService.latchWindow('settings', width: 740, height: 600);
    }
    _windowService.setMode(mode);
    if (mounted) setState(() {});
  }

  void _handleStop() {
    final streamId = _chatRepo.activeStreamId;
    if (streamId != null) {
      _chatRepo.cancelStream(streamId).catchError((error) {
        debugPrint('Rust stream cancellation failed: $error');
      });
    }
    setState(() {
      _isGenerating = false;
      _isThinking = false;
    });
  }

  void _openSettings() {
    final current = _windowService.currentMode;
    if (current != OverlayMode.settings) {
      _prevModeBeforeSettings = current;
    }
    _handleModeChanged(OverlayMode.settings);
  }

  void _closeSettings() {
    _handleModeChanged(_prevModeBeforeSettings);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: _windowService,
      builder: (context, _) {
        final mode = _windowService.currentMode;

        return Focus(
          autofocus: true,
          onKeyEvent: (node, event) {
            if (_hotkeyService.isDockShortcut(event, _config.hotkeyDock)) {
              _handleModeChanged(mode == OverlayMode.docked
                  ? OverlayMode.inputBar
                  : OverlayMode.docked);
              return KeyEventResult.handled;
            }
            if (event is KeyDownEvent &&
                event.logicalKey == LogicalKeyboardKey.escape) {
              if (mode == OverlayMode.settings) {
                _closeSettings();
              } else if (mode != OverlayMode.inputBar) {
                _handleModeChanged(OverlayMode.inputBar);
              }
              return KeyEventResult.handled;
            }
            return KeyEventResult.ignored;
          },
          child: Scaffold(
            backgroundColor:
                (mode == OverlayMode.docked || mode == OverlayMode.settings)
                    ? AppColors.background
                    : Colors.transparent,
            body: SafeArea(
              child: Column(
                children: [
                  // Draggable Title Bar (Visible in Docked and Working modes)
                  if (mode == OverlayMode.docked || mode == OverlayMode.working)
                    WindowTitleBar(
                      currentMode: mode,
                      onModeChanged: _handleModeChanged,
                      onOpenSettings: _openSettings,
                      onClose: _handleCloseToTray,
                      isSleeping: _isSleeping,
                      onToggleSleep: _toggleSleep,
                    ),

                  // Overlay mode transition. Avoid scaling the entire working
                  // or docked view: rasterizing a large text/list subtree on
                  // every scale tick is visibly worse than a slide + fade.
                  Expanded(
                    child: Center(
                      child: AnimatedSwitcher(
                        duration: const Duration(milliseconds: 260),
                        reverseDuration: const Duration(milliseconds: 180),
                        switchInCurve: Curves.easeOutCubic,
                        switchOutCurve: Curves.easeInCubic,
                        transitionBuilder:
                            (Widget child, Animation<double> animation) {
                          final isWorking =
                              child.key == const ValueKey('WorkingView');
                          final isInputBar =
                              child.key == const ValueKey('InputBarView');

                          final offsetTween = isWorking
                              ? Tween<Offset>(
                                  begin: const Offset(0.08, 0.0),
                                  end: Offset.zero)
                              : (isInputBar
                                  ? Tween<Offset>(
                                      begin: const Offset(0.0, -0.06),
                                      end: Offset.zero)
                                  : Tween<Offset>(
                                      begin: const Offset(0.0, 0.03),
                                      end: Offset.zero));

                          final curvedAnim = CurvedAnimation(
                            parent: animation,
                            curve: Curves.easeOutCubic,
                            reverseCurve: Curves.easeInCubic,
                          );

                          return SlideTransition(
                            position: offsetTween.animate(curvedAnim),
                            child: FadeTransition(
                              opacity: CurvedAnimation(
                                parent: animation,
                                curve: const Interval(0.0, 0.9,
                                    curve: Curves.easeOut),
                              ),
                              child: child,
                            ),
                          );
                        },
                        child: _buildActiveOverlayView(mode),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _buildActiveOverlayView(OverlayMode mode) {
    if (_firstRunSetupRequired && mode != OverlayMode.settings) {
      return KeyedSubtree(
        key: const ValueKey('FirstRunSetupView'),
        child: SizedBox.expand(child: _setupScreen(firstRun: true)),
      );
    }

    switch (mode) {
      case OverlayMode.inputBar:
        return KeyedSubtree(
          key: const ValueKey('InputBarView'),
          child: SizedBox.expand(
            child: InputBarView(
              onSubmit: _handlePromptSubmit,
              config: _config,
              onConfigChanged: (c) {
                unawaited(_saveQuickConfig(c));
              },
              onExpandToDocked: () => _handleModeChanged(OverlayMode.docked),
              onOpenSettings: _openSettings,
              onClose: _handleCloseToTray,
            ),
          ),
        );

      case OverlayMode.working:
        return KeyedSubtree(
          key: const ValueKey('WorkingView'),
          child: WorkingView(
            activePrompt: _activePrompt,
            streamingResponse: _streamingResponse,
            thoughtStream: _thoughtStream,
            isGenerating: _isGenerating,
            isThinking: _isThinking,
            toolEvents: _toolEvents,
            pendingToolApproval: _pendingToolApproval,
            isResolvingApproval: _isResolvingApproval,
            approvalDecision: _approvalDecision,
            approvalError: _approvalError,
            onResolveToolApproval: (approved) => unawaited(
              _resolveToolApproval(_activeSessionId, approved),
            ),
            terminalStatus: _terminalStatusMessage,
            messages: _messages,
            config: _config,
            onConfigChanged: (c) {
              unawaited(_saveQuickConfig(c));
            },
            onStop: _handleStop,
            onExpandToDocked: () => _handleModeChanged(OverlayMode.docked),
            onMinimizeToInput: () => _handleModeChanged(OverlayMode.inputBar),
            onFollowUpSubmit: _handlePromptSubmit,
          ),
        );

      case OverlayMode.docked:
        return KeyedSubtree(
          key: const ValueKey('DockedView'),
          child: DockedView(
            sessions: _sessions,
            activeSessionId: _activeSessionId,
            onSelectSession: _selectSession,
            onNewSession: _createSession,
            onRenameSession: _renameSession,
            onDeleteSession: _deleteSession,
            onBranchFromMessage: _branchFromMessage,
            messages: _messages,
            pendingToolApproval: _pendingToolApproval,
            isResolvingApproval: _isResolvingApproval,
            approvalDecision: _approvalDecision,
            approvalError: _approvalError,
            onResolveToolApproval: (approved) => unawaited(
              _resolveToolApproval(_activeSessionId, approved),
            ),
            terminalStatus: _terminalStatusMessage,
            activePrompt: _activePrompt,
            streamingResponse: _streamingResponse,
            thoughtStream: _thoughtStream,
            isGenerating: _isGenerating,
            isThinking: _isThinking,
            toolEvents: _toolEvents,
            contextStats: _contextStats,
            skills: _skills,
            config: _config,
            onConfigChanged: (c) {
              unawaited(_saveQuickConfig(c));
            },
            hardwareProfile: _hardwareProfile,
            onSubmitPrompt: _handlePromptSubmit,
            onStop: _handleStop,
            onOpenSettings: _openSettings,
            onInstallSkill: (skill) async {
              final identity = skill.installPath ?? skill.name;
              if (!_skillOperations.add(identity)) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('${skill.name} is already updating')),
                );
                return;
              }
              try {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('Installing ${skill.name}...')),
                );
                await _skillsRepo.installSkill(skill);
                await _loadSkills();
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    SnackBar(content: Text('Installed ${skill.name}')),
                  );
                }
              } catch (error) {
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    SnackBar(
                      content: Text('Skill install failed: $error'),
                      backgroundColor: Colors.red.shade800,
                    ),
                  );
                }
              } finally {
                _skillOperations.remove(identity);
              }
            },
            onRemoveSkill: (skill) async {
              final identity = skill.installPath ?? skill.name;
              if (!_skillOperations.add(identity)) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('${skill.name} is already changing')),
                );
                return;
              }
              try {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('Removing ${skill.name}...')),
                );
                await _skillsRepo.removeSkill(skill);
                await _loadSkills();
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    SnackBar(content: Text('Removed ${skill.name}')),
                  );
                }
              } catch (error) {
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    SnackBar(
                      content: Text('Skill removal failed: $error'),
                      backgroundColor: Colors.red.shade800,
                    ),
                  );
                }
              } finally {
                _skillOperations.remove(identity);
              }
            },
          ),
        );

      case OverlayMode.settings:
        return KeyedSubtree(
          key: const ValueKey('SettingsView'),
          child: SizedBox.expand(
            child: SettingsDialog(
              config: _config,
              hardwareProfile: _hardwareProfile,
              hotkeyService: _hotkeyService,
              isOverlay: true,
              onSave: _saveSettings,
              onClose: _closeSettings,
              setupTab: _setupScreen(),
            ),
          ),
        );
    }
  }
}
