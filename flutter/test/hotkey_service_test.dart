import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/services/hotkey_service.dart';
import 'package:piertanova/data/services/window_service.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('HotkeyBinding', () {
    test('parses supported modifiers and key values canonically', () {
      final binding = HotkeyBinding.parse('control + SHIFT + space');

      expect(binding.canonical, 'Ctrl + Shift + Space');
      expect(binding.modifiers, 0x0006);
      expect(binding.virtualKey, 0x20);
      expect(binding.logicalKeyId, LogicalKeyboardKey.space.keyId);

      final functionKey = HotkeyBinding.parse('Alt + F11');
      expect(functionKey.virtualKey, 0x7a);
      expect(functionKey.logicalKeyId, LogicalKeyboardKey.f11.keyId);
    });

    test('rejects unsupported, ambiguous, or unsafe key combinations', () {
      for (final binding in <String>[
        'D',
        'Ctrl + Ctrl + D',
        'Ctrl + D + E',
        'Ctrl + F12',
        'Win + D',
        'Ctrl + Enter',
        'Ctrl + ',
      ]) {
        expect(
          () => HotkeyBinding.parse(binding),
          throwsFormatException,
          reason: binding,
        );
      }
    });
  });

  testWidgets('configured dock shortcut matches only its exact local chord',
      (tester) async {
    final channel = const MethodChannel('piertanova/test_hotkey_local');
    final windowService = WindowService.withChannel(channel);
    final service = HotkeyService(windowService: windowService);
    final keyboard = HardwareKeyboard.instance;
    keyboard.clearState();
    addTearDown(() {
      keyboard.clearState();
      service.dispose();
      windowService.dispose();
    });

    void sendDown(PhysicalKeyboardKey physical, LogicalKeyboardKey logical) {
      keyboard.handleKeyEvent(KeyDownEvent(
        physicalKey: physical,
        logicalKey: logical,
        timeStamp: Duration.zero,
      ));
    }

    sendDown(PhysicalKeyboardKey.controlLeft, LogicalKeyboardKey.controlLeft);
    final dockEvent = KeyDownEvent(
      physicalKey: PhysicalKeyboardKey.keyD,
      logicalKey: LogicalKeyboardKey.keyD,
      timeStamp: Duration.zero,
    );
    expect(service.isDockShortcut(dockEvent, 'Ctrl + D'), isTrue);
    expect(service.isDockShortcut(dockEvent, 'Ctrl + Shift + D'), isFalse);

    sendDown(PhysicalKeyboardKey.shiftLeft, LogicalKeyboardKey.shiftLeft);
    expect(service.isDockShortcut(dockEvent, 'Ctrl + D'), isFalse);
    expect(service.isDockShortcut(dockEvent, 'Ctrl + Shift + D'), isTrue);
  });

  testWidgets('saved summon binding becomes active through the native channel',
      (tester) async {
    final channel = const MethodChannel('piertanova/test_hotkey_register');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final calls = <MethodCall>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    final windowService = WindowService.withChannel(channel);
    final service = HotkeyService(windowService: windowService);
    addTearDown(() {
      service.dispose();
      windowService.dispose();
      messenger.setMockMethodCallHandler(channel, null);
    });

    await service.initializeSummon('Ctrl + Shift + Space');

    expect(service.savedSummonHotkey, 'Ctrl + Shift + Space');
    expect(service.activeSummonHotkey, 'Ctrl + Shift + Space');
    expect(calls, hasLength(1));
    expect(calls.single.method, 'registerGlobalHotkey');
    expect(calls.single.arguments, {
      'modifiers': 0x0006,
      'virtualKey': 0x20,
    });
  });

  testWidgets(
      'registration conflict keeps prior active binding and saved value',
      (tester) async {
    final channel = const MethodChannel('piertanova/test_hotkey_rollback');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      final arguments = call.arguments as Map<Object?, Object?>;
      if (arguments['virtualKey'] == 0x44) {
        throw PlatformException(
          code: 'HOTKEY_CONFLICT',
          message: 'The shortcut is already registered.',
        );
      }
      return null;
    });
    final windowService = WindowService.withChannel(channel);
    final service = HotkeyService(windowService: windowService);
    addTearDown(() {
      service.dispose();
      windowService.dispose();
      messenger.setMockMethodCallHandler(channel, null);
    });

    await service.initializeSummon('Ctrl + Shift + Space');
    await expectLater(
      service.rebindSummon('Ctrl + D'),
      throwsA(isA<HotkeyRegistrationException>().having(
        (error) => error.message,
        'message',
        contains('another application'),
      )),
    );

    expect(service.savedSummonHotkey, 'Ctrl + Shift + Space');
    expect(service.activeSummonHotkey, 'Ctrl + Shift + Space');
    expect(service.summonError, contains('another application'));
  });

  testWidgets('native global summon message reaches the window callback',
      (tester) async {
    final channel = const MethodChannel('piertanova/test_hotkey_event');
    final windowService = WindowService.withChannel(channel);
    var summonCount = 0;
    windowService.onGlobalSummon = () => summonCount++;
    addTearDown(windowService.dispose);

    await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .handlePlatformMessage(
      channel.name,
      const StandardMethodCodec()
          .encodeMethodCall(const MethodCall('globalSummon')),
      null,
    );

    expect(summonCount, 1);
  });

  testWidgets('explicit native unregister propagates cleanup failures',
      (tester) async {
    final channel = const MethodChannel('piertanova/test_hotkey_cleanup');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final calls = <String>[];
    var failUnregister = false;
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      if (call.method == 'unregisterGlobalHotkey' && failUnregister) {
        throw PlatformException(
          code: 'HOTKEY_UNREGISTER_FAILED',
          message: 'Hotkey id 42240 remains tracked.',
        );
      }
      return null;
    });
    final windowService = WindowService.withChannel(channel);
    addTearDown(() {
      windowService.dispose();
      messenger.setMockMethodCallHandler(channel, null);
    });

    await windowService.registerGlobalHotkey(
      modifiers: 0x0006,
      virtualKey: 0x20,
    );
    await windowService.unregisterGlobalHotkey();
    failUnregister = true;
    await expectLater(
      windowService.unregisterGlobalHotkey(),
      throwsA(isA<PlatformException>()
          .having((error) => error.code, 'code', 'HOTKEY_UNREGISTER_FAILED')
          .having((error) => error.message, 'message',
              contains('remains tracked'))),
    );

    expect(calls, [
      'registerGlobalHotkey',
      'unregisterGlobalHotkey',
      'unregisterGlobalHotkey',
    ]);
  });
}
