import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// Supported visual modes for the Piertanova window overlay.
enum OverlayMode {
  inputBar, // Compact floating prompt pill (660x82)
  working, // Expanded reasoning/streaming card (440 wide latched)
  docked, // Full desktop assistant window (1240x820)
  settings, // Dedicated standard settings window (740x600 centered)
}

/// Service managing desktop window geometry, acrylic blur states, and overlay sizing.
class WindowService extends ChangeNotifier {
  static final WindowService _instance = WindowService._internal();
  factory WindowService() => _instance;

  WindowService._internal() : _channel = _nativeChannel {
    _installMethodHandler();
  }

  /// Create an isolated window service around a channel, for integration tests
  /// and alternate embedders that provide the same native contract.
  WindowService.withChannel(MethodChannel channel) : _channel = channel {
    _installMethodHandler();
  }

  static const MethodChannel _nativeChannel =
      MethodChannel('piertanova/window_control');

  final MethodChannel _channel;

  void _installMethodHandler() {
    _channel.setMethodCallHandler(_handleNativeCall);
  }

  OverlayMode _currentMode = OverlayMode.inputBar;
  OverlayMode get currentMode => _currentMode;

  bool _isAlwaysOnTop = true;
  bool get isAlwaysOnTop => _isAlwaysOnTop;

  VoidCallback? onQuitRequested;
  VoidCallback? onTrayShow;
  VoidCallback? onGlobalSummon;

  Future<dynamic> _handleNativeCall(MethodCall call) async {
    switch (call.method) {
      case 'requestQuit':
        if (onQuitRequested != null) {
          onQuitRequested!();
        } else {
          await forceClose();
        }
        break;
      case 'trayShow':
        onTrayShow?.call();
        break;
      case 'globalSummon':
        onGlobalSummon?.call();
        break;
    }
  }

  /// Start moving the desktop window via OS window manager.
  Future<void> startDrag() async {
    try {
      await _channel.invokeMethod('startDrag');
    } catch (_) {}
  }

  /// Show and bring the desktop window to front.
  Future<void> show() async {
    try {
      await _channel.invokeMethod('show');
    } catch (_) {}
  }

  /// Register or transactionally replace the system-wide summon shortcut.
  ///
  /// The native runner reports conflicts as a [PlatformException] with code
  /// `HOTKEY_CONFLICT`; it keeps the previous registration active on failure.
  Future<void> registerGlobalHotkey({
    required int modifiers,
    required int virtualKey,
  }) async {
    await _channel.invokeMethod<void>('registerGlobalHotkey', {
      'modifiers': modifiers,
      'virtualKey': virtualKey,
    });
  }

  /// Release the current summon shortcut. The runner also releases it during
  /// native window destruction, including forced process exit.
  Future<void> unregisterGlobalHotkey() async {
    await _channel.invokeMethod<void>('unregisterGlobalHotkey');
  }

  /// Hide the desktop window to the system tray.
  Future<void> hide() async {
    try {
      await _channel.invokeMethod('hide');
    } catch (_) {}
  }

  /// Minimize the desktop window to the taskbar.
  Future<void> minimize() async {
    try {
      await _channel.invokeMethod('minimize');
    } catch (_) {}
  }

  /// Maximize or restore the desktop window.
  Future<void> maximizeOrRestore() async {
    try {
      await _channel.invokeMethod('maximize');
    } catch (_) {}
  }

  /// Close or dismiss the desktop window into the system tray.
  Future<void> close() async {
    try {
      await _channel.invokeMethod('hide');
    } catch (_) {}
  }

  /// Force close the application immediately without confirmation.
  Future<void> forceClose() async {
    try {
      await _channel.invokeMethod('forceClose');
    } catch (_) {}
  }

  /// Reposition or latch the window to desktop edges or center.
  /// If [immediate] is true, bypasses the 200ms glide and snaps directly to the target bounds.
  Future<void> latchWindow(String position,
      {int? width, int? height, bool immediate = false}) async {
    try {
      await _channel.invokeMethod('latchWindow', {
        'position': position,
        'width': width ??
            (position == 'center' ? 720 : (position == 'docked' ? 1080 : 460)),
        'height': height ?? 0,
        'immediate': immediate,
      });
    } catch (e) {
      debugPrint('WindowService.latchWindow error: $e');
      rethrow;
    }
  }

  /// Set the window overlay mode and notify listeners.
  void setMode(OverlayMode mode) {
    if (_currentMode != mode) {
      _currentMode = mode;
      _isAlwaysOnTop = mode != OverlayMode.docked;
      notifyListeners();
    }
  }

  /// Toggle between minimal input bar and docked full window.
  void toggleDocked() {
    if (_currentMode == OverlayMode.docked) {
      setMode(OverlayMode.inputBar);
    } else {
      setMode(OverlayMode.docked);
    }
  }

  /// Get dimensions corresponding to the active overlay mode.
  Size getTargetSize() {
    switch (_currentMode) {
      case OverlayMode.inputBar:
        return const Size(640, 72);
      case OverlayMode.working:
        return const Size(820, 540);
      case OverlayMode.docked:
        return const Size(1200, 800);
      case OverlayMode.settings:
        return const Size(740, 600);
    }
  }

  @override
  void dispose() {
    onQuitRequested = null;
    onTrayShow = null;
    onGlobalSummon = null;
    _channel.setMethodCallHandler(null);
    super.dispose();
  }
}
