import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// Keyboard action handler for Piertanova global desktop shortcuts.
class HotkeyService extends ChangeNotifier {
  static final HotkeyService _instance = HotkeyService._internal();
  factory HotkeyService() => _instance;
  HotkeyService._internal();

  String _summonHotkey = 'Ctrl + Shift + Space';
  String _dockHotkey = 'Ctrl + D';

  String get summonHotkey => _summonHotkey;
  String get dockHotkey => _dockHotkey;

  void updateSummonHotkey(String newHotkey) {
    _summonHotkey = newHotkey;
    notifyListeners();
  }

  void updateDockHotkey(String newHotkey) {
    _dockHotkey = newHotkey;
    notifyListeners();
  }

  /// Check if a key event matches summon hotkey (Ctrl + Shift + Space).
  bool isSummonShortcut(KeyEvent event) {
    if (event is! KeyDownEvent) return false;
    final isCtrl = HardwareKeyboard.instance.isControlPressed;
    final isShift = HardwareKeyboard.instance.isShiftPressed;
    final isSpace = event.logicalKey == LogicalKeyboardKey.space;
    return isCtrl && isShift && isSpace;
  }

  /// Check if a key event matches dock toggle shortcut (Ctrl + D).
  bool isDockShortcut(KeyEvent event) {
    if (event is! KeyDownEvent) return false;
    final isCtrl = HardwareKeyboard.instance.isControlPressed;
    final isD = event.logicalKey == LogicalKeyboardKey.keyD;
    return isCtrl && isD;
  }

  /// Check if a key event matches escape dismiss.
  bool isEscapeShortcut(KeyEvent event) {
    if (event is! KeyDownEvent) return false;
    return event.logicalKey == LogicalKeyboardKey.escape;
  }
}
