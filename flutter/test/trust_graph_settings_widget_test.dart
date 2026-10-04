import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/ui/features/overlay/widgets/source_evidence_panel.dart';
import 'package:piertanova/ui/features/settings/widgets/trust_graph_settings.dart';

void main() {
  testWidgets(
      'Trust Graph edits explicit preferences and keeps aggregates separate',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 1200);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    final preferences = <String, int>{'existing.example': 1};
    final writes = <String>[];
    final state = DomainPreferenceState();
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: TrustGraphSettingsView(
          preferenceState: state,
          preferenceLoader: () async => Map.of(preferences),
          preferenceWriter: (domain, preference) async {
            writes.add('$domain:$preference');
            if (preference == null) {
              preferences.remove(domain);
            } else {
              preferences[domain] = preference;
            }
          },
        ),
      ),
    ));
    await tester.pumpAndSettle();

    expect(find.text('Your domain preferences'), findsOneWidget);
    expect(find.text('existing.example'), findsOneWidget);
    expect(find.text('Your preference: positive'), findsOneWidget);
    expect(find.text('Add Trusted Domain'), findsNothing);
    expect(find.text('Initial Trust Score:'), findsNothing);
    expect(
        find.text('Curated and historical aggregate scores'), findsOneWidget);
    expect(find.textContaining('origin was not recorded'), findsOneWidget);

    final domainField = find.byKey(const ValueKey('domain-preference-input'));
    await tester.enterText(domainField, ' new.example ');
    await tester.pump();
    await tester
        .tap(find.byKey(const ValueKey('add-negative-domain-preference')));
    await tester.pumpAndSettle();
    expect(writes, ['new.example:-1']);
    expect(find.text('Your preference: negative'), findsOneWidget);

    await tester.tap(
        find.byKey(const ValueKey('clear-domain-preference-existing.example')));
    await tester.pumpAndSettle();
    expect(writes, ['new.example:-1', 'existing.example:null']);
    expect(find.text('existing.example'), findsNothing);
  });

  testWidgets('Trust Graph reports preference write failure', (tester) async {
    final state = DomainPreferenceState();
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: TrustGraphSettingsView(
          preferenceState: state,
          preferenceLoader: () async => const {},
          preferenceWriter: (_, __) async =>
              throw StateError('fixture offline'),
        ),
      ),
    ));
    await tester.pumpAndSettle();
    await tester.enterText(
        find.byKey(const ValueKey('domain-preference-input')),
        'offline.example');
    await tester.pump();
    await tester
        .tap(find.byKey(const ValueKey('add-positive-domain-preference')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not save domain preference'),
        findsOneWidget);
    expect(find.text('offline.example'), findsOneWidget);
  });
}
