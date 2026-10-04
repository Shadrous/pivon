import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'window_service.dart';

/// A supported Windows global shortcut and its Win32/Flutter key identities.
class HotkeyBinding {
  const HotkeyBinding({
    required this.canonical,
    required this.modifiers,
    required this.virtualKey,
    required this.logicalKeyId,
  });

  final String canonical;
  final int modifiers;
  final int virtualKey;
  final int logicalKeyId;

  /// Parse a saved shortcut such as `Ctrl + Shift + Space`.
  ///
  /// Supported modifiers are Ctrl, Alt and Shift. Supported keys are letters,
  /// digits, Space and F1-F11. A modifier is required so the app never captures
  /// an unmodified key, and F12 is excluded because Windows reserves it for
  /// debuggers.
  static HotkeyBinding parse(String source) {
    final parts = source.split('+').map((part) => part.trim()).toList();
    if (parts.any((part) => part.isEmpty)) {
      throw FormatException('Use modifiers and one key separated by +.');
    }

    var modifiers = 0;
    String? key;
    for (final part in parts) {
      switch (part.toLowerCase()) {
        case 'ctrl':
        case 'control':
          if ((modifiers & _modControl) != 0) {
            throw FormatException('Ctrl is listed more than once.');
          }
          modifiers |= _modControl;
          break;
        case 'alt':
          if ((modifiers & _modAlt) != 0) {
            throw FormatException('Alt is listed more than once.');
          }
          modifiers |= _modAlt;
          break;
        case 'shift':
          if ((modifiers & _modShift) != 0) {
            throw FormatException('Shift is listed more than once.');
          }
          modifiers |= _modShift;
          break;
        default:
          if (key != null) {
            throw FormatException('Choose exactly one shortcut key.');
          }
          key = _canonicalKey(part);
      }
    }

    if (modifiers == 0) {
      throw FormatException(
          'A global shortcut must include Ctrl, Alt or Shift.');
    }
    if (key == null) {
      throw FormatException('Choose a shortcut key.');
    }

    final virtualKey = _virtualKeyFor(key);
    return HotkeyBinding(
      canonical: '${_canonicalModifiers(modifiers)}$key',
      modifiers: modifiers,
      virtualKey: virtualKey,
      logicalKeyId: _logicalKeyIdFor(key),
    );
  }
}

const int _modAlt = 0x0001;
const int _modControl = 0x0002;
const int _modShift = 0x0004;

String _canonicalModifiers(int modifiers) {
  final values = <String>[
    if ((modifiers & _modControl) != 0) 'Ctrl',
    if ((modifiers & _modAlt) != 0) 'Alt',
    if ((modifiers & _modShift) != 0) 'Shift',
  ];
  return '${values.join(' + ')} + ';
}

String _canonicalKey(String source) {
  final value = source.toUpperCase();
  if (value.length == 1 &&
      ((value.codeUnitAt(0) >= 0x41 && value.codeUnitAt(0) <= 0x5a) ||
          (value.codeUnitAt(0) >= 0x30 && value.codeUnitAt(0) <= 0x39))) {
    return value;
  }
  if (value == 'SPACE') return 'Space';
  final functionKey = RegExp(r'^F([1-9]|1[0-1])$').firstMatch(value);
  if (functionKey != null) return 'F${functionKey.group(1)}';
  if (value == 'F12') {
    throw FormatException('F12 is reserved by Windows for debugging.');
  }
  throw FormatException('Unsupported shortcut key "$source".');
}

int _virtualKeyFor(String key) {
  if (key == 'Space') return 0x20;
  if (key.startsWith('F')) return 0x70 + int.parse(key.substring(1)) - 1;
  return key.codeUnitAt(0);
}

int _logicalKeyIdFor(String key) {
  if (key == 'Space') return LogicalKeyboardKey.space.keyId;
  if (key.startsWith('F')) {
    return switch (key) {
      'F1' => LogicalKeyboardKey.f1.keyId,
      'F2' => LogicalKeyboardKey.f2.keyId,
      'F3' => LogicalKeyboardKey.f3.keyId,
      'F4' => LogicalKeyboardKey.f4.keyId,
      'F5' => LogicalKeyboardKey.f5.keyId,
      'F6' => LogicalKeyboardKey.f6.keyId,
      'F7' => LogicalKeyboardKey.f7.keyId,
      'F8' => LogicalKeyboardKey.f8.keyId,
      'F9' => LogicalKeyboardKey.f9.keyId,
      'F10' => LogicalKeyboardKey.f10.keyId,
      _ => LogicalKeyboardKey.f11.keyId,
    };
  }
  return key.toLowerCase().codeUnitAt(0);
}

/// Failure to make a saved summon shortcut active.
class HotkeyRegistrationException implements Exception {
  const HotkeyRegistrationException(this.message, {this.binding, this.cause});

  final String message;
  final String? binding;
  final Object? cause;

  @override
  String toString() => message;
}

/// Owns saved-versus-active hotkey state and validates configured bindings.
///
/// Windows registration and hotkey events remain owned by [WindowService].
class HotkeyService extends ChangeNotifier {
  HotkeyService({required WindowService windowService})
      : _windowService = windowService;

  final WindowService _windowService;
  String _savedSummonHotkey = 'Ctrl + Shift + Space';
  String? _activeSummonHotkey;
  String? _summonError;

  String get savedSummonHotkey => _savedSummonHotkey;
  String? get activeSummonHotkey => _activeSummonHotkey;
  String? get summonError => _summonError;

  /// Record the persisted chord, then try to activate it with Windows.
  Future<void> initializeSummon(String savedBinding) async {
    setSavedSummon(savedBinding);
    await rebindSummon(savedBinding);
  }

  /// Change the active registration without claiming the setting was saved.
  ///
  /// RegisterHotKey activates the candidate before the old registration is
  /// released. On conflict, the old binding remains active and this method
  /// throws so the caller can leave persisted configuration untouched.
  Future<void> rebindSummon(String candidate) async {
    late final HotkeyBinding binding;
    try {
      binding = HotkeyBinding.parse(candidate);
    } on FormatException catch (error) {
      _summonError = error.message;
      notifyListeners();
      throw HotkeyRegistrationException(
        _summonError!,
        binding: candidate,
        cause: error,
      );
    }

    if (_activeSummonHotkey == binding.canonical) {
      _summonError = null;
      notifyListeners();
      return;
    }

    try {
      await _windowService.registerGlobalHotkey(
        modifiers: binding.modifiers,
        virtualKey: binding.virtualKey,
      );
      _activeSummonHotkey = binding.canonical;
      _summonError = null;
      notifyListeners();
    } catch (error) {
      if (error is PlatformException &&
          error.code == 'HOTKEY_STATE_UNCERTAIN') {
        _activeSummonHotkey = null;
      }
      _summonError = _registrationError(error, binding.canonical);
      notifyListeners();
      throw HotkeyRegistrationException(
        _summonError!,
        binding: binding.canonical,
        cause: error,
      );
    }
  }

  /// Update the saved label only after the configuration owner confirms save.
  void setSavedSummon(String persisted) {
    if (_savedSummonHotkey == persisted) return;
    _savedSummonHotkey = persisted;
    notifyListeners();
  }

  /// Retry the currently saved summon binding after a registration failure.
  Future<void> retrySavedSummon() => rebindSummon(_savedSummonHotkey);

  /// Match the configured app-local dock shortcut while the overlay has focus.
  bool isDockShortcut(KeyEvent event, String savedDock) {
    if (event is! KeyDownEvent) return false;
    late final HotkeyBinding binding;
    try {
      binding = HotkeyBinding.parse(savedDock);
    } on FormatException {
      return false;
    }

    final keyboard = HardwareKeyboard.instance;
    return event.logicalKey.keyId == binding.logicalKeyId &&
        keyboard.isControlPressed == ((binding.modifiers & _modControl) != 0) &&
        keyboard.isAltPressed == ((binding.modifiers & _modAlt) != 0) &&
        keyboard.isShiftPressed == ((binding.modifiers & _modShift) != 0) &&
        !keyboard.isMetaPressed;
  }
}

String _registrationError(Object error, String binding) {
  if (error is PlatformException) {
    if (error.code == 'HOTKEY_CONFLICT') {
      return 'Could not activate $binding because another application already owns that shortcut.';
    }
    if (error.code == 'HOTKEY_STATE_UNCERTAIN') {
      return 'Windows could not confirm which shortcut is active. Retry the saved shortcut.';
    }
    if (error.message?.isNotEmpty ?? false) return error.message!;
  }
  return 'Could not activate $binding: $error';
}
