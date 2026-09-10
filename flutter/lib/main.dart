import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'data/models/config_model.dart';
import 'data/models/hardware_model.dart';
import 'data/models/session_model.dart';
import 'data/models/skill_model.dart';
import 'data/models/stream_event.dart';
import 'data/repositories/chat_repository.dart';
import 'data/repositories/settings_repository.dart';
import 'data/repositories/skills_repository.dart';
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

  _SessionStreamState(this.prompt);

  void apply(StreamEvent event) {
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
        toolEvents.add({
          'tool_name': event.toolName,
          'arguments': event.arguments,
          'output': null,
        });
        break;
      case StreamEventType.toolFinished:
        final index = toolEvents.lastIndexWhere(
          (tool) =>
              tool['tool_name'] == event.toolName && tool['output'] == null,
        );
        if (index != -1) toolEvents[index]['output'] = event.output;
        break;
      case StreamEventType.contextUpdate:
        contextStats = event.stats;
        break;
      case StreamEventType.completed:
      case StreamEventType.cancelled:
        isGenerating = false;
        isThinking = false;
        terminal = true;
        if (response.trim().isEmpty &&
            (event.fullContent?.trim().isNotEmpty ?? false)) {
          response = event.fullContent!;
        }
        break;
      case StreamEventType.error:
        isGenerating = false;
        isThinking = false;
        response += '\n\n[Error: ${event.errorMessage}]';
        break;
      case StreamEventType.toolApprovalRequired:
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
  final OverlayMode? initialMode;

  const PiertanovaOverlayContainer({
    super.key,
    this.startMinimized = false,
    this.chatRepository,
    this.settingsRepository,
    this.skillsRepository,
    this.initialMode,
  });

  @override
  State<PiertanovaOverlayContainer> createState() =>
      _PiertanovaOverlayContainerState();
}

class _PiertanovaOverlayContainerState
    extends State<PiertanovaOverlayContainer> {
  final WindowService _windowService = WindowService();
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

  String _activePrompt = '';
  String _streamingResponse = '';
  String _thoughtStream = '';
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
  bool _isQuitting = false;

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
    _loadInitialData();
  }

  @override
  void dispose() {
    for (final subscription in _streamSubscriptions.values) {
      unawaited(subscription.cancel());
    }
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
      await RustBridgeService().shutdownRuntime();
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
        }
        return;
      }
      if (!RustBridgeService().isInitialized) return;
    }
    _config = _settingsRepo.getConfig();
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
              'role': message.role,
              'content': message.content ?? '',
              if (message.name != null) 'name': message.name,
              if (message.toolCallId != null)
                'tool_call_id': message.toolCallId,
              if (message.toolCallsJson != null)
                'tool_calls_json': message.toolCallsJson,
            }));
    });
  }

  void _restoreStreamState(String sessionId) {
    final state = _streamStates[sessionId];
    if (state == null || state.terminal) {
      _activePrompt = '';
      _streamingResponse = '';
      _thoughtStream = '';
      _toolEvents.clear();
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
        if (event.type == StreamEventType.completed ||
            event.type == StreamEventType.cancelled) {
          _streamSubscriptions.remove(streamSessionId);
        }
        setState(() {
          if (belongsToDisplayedSession) {
            if (event.type == StreamEventType.completed ||
                event.type == StreamEventType.cancelled) {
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
        streamState.isGenerating = false;
        streamState.isThinking = false;
        streamState.response += '\n\n[Stream Error: $err]';
        if (_activeSessionId == streamSessionId) {
          setState(() => _restoreStreamState(streamSessionId));
        }
      },
      onDone: () {
        _streamSubscriptions.remove(streamSessionId);
        if (!mounted || !streamState.isGenerating) return;
        streamState.isGenerating = false;
        streamState.isThinking = false;
        streamState.response += '\n\n[Stream closed before completion]';
        if (_activeSessionId == streamSessionId) {
          setState(() => _restoreStreamState(streamSessionId));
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

  Future<void> _reloadCompletedSession(String sessionId) async {
    final generation = _selectionGeneration;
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
              'role': message.role,
              'content': message.content ?? '',
              if (message.name != null) 'name': message.name,
              if (message.toolCallId != null)
                'tool_call_id': message.toolCallId,
              if (message.toolCallsJson != null)
                'tool_calls_json': message.toolCallsJson,
            }));
    });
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
            if (event is KeyDownEvent &&
                event.logicalKey == LogicalKeyboardKey.keyD &&
                HardwareKeyboard.instance.isControlPressed) {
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
    switch (mode) {
      case OverlayMode.inputBar:
        return KeyedSubtree(
          key: const ValueKey('InputBarView'),
          child: SizedBox.expand(
            child: InputBarView(
              onSubmit: _handlePromptSubmit,
              config: _config,
              onConfigChanged: (c) {
                setState(() => _config = c);
                _settingsRepo.saveConfig(c);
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
            messages: _messages,
            config: _config,
            onConfigChanged: (c) {
              setState(() => _config = c);
              _settingsRepo.saveConfig(c);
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
            messages: _messages,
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
              setState(() => _config = c);
              _settingsRepo.saveConfig(c);
            },
            hardwareProfile: _hardwareProfile,
            onSubmitPrompt: _handlePromptSubmit,
            onStop: _handleStop,
            onOpenSettings: _openSettings,
            onInstallSkill: (skill) async {
              await _skillsRepo.installSkill(skill);
              ScaffoldMessenger.of(context).showSnackBar(
                SnackBar(content: Text('Installed skill ${skill.name}')),
              );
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
              isOverlay: true,
              onSave: (c) async {
                setState(() => _config = c);
                await _settingsRepo.saveConfig(c);
              },
              onClose: _closeSettings,
            ),
          ),
        );
    }
  }
}
