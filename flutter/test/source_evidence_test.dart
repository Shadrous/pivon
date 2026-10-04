import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/source_evidence_model.dart';
import 'package:piertanova/ui/features/overlay/widgets/source_evidence_panel.dart';

Map<String, dynamic> _sourceJson({
  required String id,
  required String title,
  String domain = 'example.org',
}) =>
    {
      'source_id': id,
      'url': 'https://$domain/$id',
      'title': title,
      'snippet': 'Evidence preview for $title',
      'domain': domain,
      'provider': 'fixture',
      'relevance_score': 0.8,
      'rank_score': 0.9,
      'domain_prior_score': 0.5,
      'legacy_rating_count': 4,
      'domain_preference': null,
      'preference_available': true,
    };

void main() {
  test('source DTO decodes structured fields and old messages default to none',
      () {
    final source = SourceEvidence.decodeList(
      jsonEncode([_sourceJson(id: 'one', title: 'Evidence')]),
    ).single;
    expect(source.sourceId, 'one');
    expect(source.relevanceScore, 0.8);
    expect(source.domainPreference, isNull);

    final oldMessage = MessageRecord.fromJson({
      'id': 'old-tool',
      'session_id': 'session',
      'role': 'tool',
      'content': 'legacy result',
      'token_count': 1,
      'created_at': 1,
    });
    expect(oldMessage.sourcesJson, isNull);
    final withSources = MessageRecord.fromJson({
      'id': 'new-tool',
      'session_id': 'session',
      'role': 'tool',
      'content': 'structured result',
      'sources_json': '[{"source_id":"one"}]',
      'token_count': 1,
      'created_at': 1,
    });
    expect(withSources.sourcesJson, '[{"source_id":"one"}]');
  });

  test('turn source grouping follows exact call ids and never tool names', () {
    final envelope = {
      'role': 'assistant',
      'tool_calls_json': jsonEncode([
        {
          'id': 'call-a',
          'function': {'name': 'search'}
        },
        {
          'id': 'call-b',
          'function': {'name': 'search'}
        },
      ]),
    };
    final messages = [
      {'role': 'user', 'content': 'Find evidence.'},
      envelope,
      {
        'role': 'tool',
        'name': 'search',
        'tool_call_id': 'call-a',
        'sources_json': jsonEncode([_sourceJson(id: 'a', title: 'A')]),
      },
      {
        'role': 'tool',
        'name': 'search',
        'tool_call_id': 'call-b',
        'sources_json': jsonEncode([_sourceJson(id: 'b', title: 'B')]),
      },
      {
        'role': 'tool',
        'name': 'search',
        'tool_call_id': 'call-other-turn',
        'sources_json': jsonEncode([_sourceJson(id: 'other', title: 'Other')]),
      },
      {
        'role': 'assistant',
        'content': 'Final grounded answer.',
      },
    ];
    final answer = messages.last;

    expect(
      sourcesForAssistantTurn(answer, messages)
          .map((source) => source.sourceId),
      ['a', 'b'],
    );
    expect(sourcesForAssistantTurn(envelope, messages), isEmpty);
  });

  testWidgets('Sources is collapsed and votes replace and clear by domain',
      (tester) async {
    final sources = [
      SourceEvidence.fromJson(_sourceJson(id: 'first', title: 'First')),
      SourceEvidence.fromJson(_sourceJson(id: 'second', title: 'Second')),
    ];
    final preferences = <String, int>{};
    final writes = <String>[];

    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SourceEvidencePanel(
          sources: sources,
          loadPreferences: () async => Map.of(preferences),
          setPreference: (domain, preference) async {
            writes.add('$domain:$preference');
            if (preference == null) {
              preferences.remove(domain);
            } else {
              preferences[domain] = preference;
            }
          },
          openLink: (_) async {},
          preferenceState: DomainPreferenceState(),
        ),
      ),
    ));

    expect(find.text('First'), findsNothing);
    await tester.tap(find.text('Sources (2)'));
    await tester.pumpAndSettle();
    expect(find.text('Evidence preview for First'), findsOneWidget);
    expect(find.text('Evidence preview for Second'), findsOneWidget);
    expect(find.text('Domain preference: None'), findsNWidgets(2));

    await tester.tap(find.byKey(const ValueKey('source-up-first')));
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: Positive'), findsNWidgets(2));
    expect(writes, ['example.org:1']);

    await tester.tap(find.byKey(const ValueKey('source-down-second')));
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: Negative'), findsNWidgets(2));
    expect(writes, ['example.org:1', 'example.org:-1']);

    await tester.tap(find.byKey(const ValueKey('source-clear-first')));
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: None'), findsNWidgets(2));
    expect(writes, ['example.org:1', 'example.org:-1', 'example.org:null']);
  });

  testWidgets(
      'domain votes synchronize across source panels and clear stale data',
      (tester) async {
    final state = DomainPreferenceState();
    final first = SourceEvidence.fromJson({
      ..._sourceJson(id: 'turn-one', title: 'Turn One'),
      'domain_preference': -1,
    });
    final second = SourceEvidence.fromJson({
      ..._sourceJson(id: 'turn-two', title: 'Turn Two'),
      'domain_preference': -1,
    });
    final preferences = <String, int>{};
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: Column(children: [
          SourceEvidencePanel(
            sources: [first],
            preferenceState: state,
            loadPreferences: () async => Map.of(preferences),
            setPreference: (domain, preference) async {
              if (preference == null) {
                preferences.remove(domain);
              } else {
                preferences[domain] = preference;
              }
            },
            openLink: (_) async {},
          ),
          SourceEvidencePanel(
            sources: [second],
            preferenceState: state,
            loadPreferences: () async => Map.of(preferences),
            setPreference: (domain, preference) async {
              if (preference == null) {
                preferences.remove(domain);
              } else {
                preferences[domain] = preference;
              }
            },
            openLink: (_) async {},
          ),
        ]),
      ),
    ));
    await tester.tap(find.text('Sources (1)').first);
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: None'), findsOneWidget);
    expect(find.text('Domain preference: Negative'), findsNothing);
    await tester.tap(find.byKey(const ValueKey('source-up-turn-one')));
    await tester.pumpAndSettle();

    await tester.tap(find.text('Sources (1)').last);
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: Positive'), findsNWidgets(2));
    await tester.tap(find.byKey(const ValueKey('source-clear-turn-two')));
    await tester.pumpAndSettle();
    expect(find.text('Domain preference: None'), findsNWidgets(2));
  });

  testWidgets('untrusted source URL cannot be opened', (tester) async {
    final source = SourceEvidence.fromJson({
      ..._sourceJson(id: 'unsafe', title: 'Unsafe'),
      'url': 'https://evil.example/path',
    });
    var opened = false;
    final allowedHttp = SourceEvidence.fromJson({
      ..._sourceJson(id: 'http', title: 'HTTP article'),
      'url': 'http://example.org/http',
    });
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SourceEvidencePanel(
          sources: [source, allowedHttp],
          loadPreferences: () async => const {},
          setPreference: (_, __) async {},
          openLink: (_) async {
            opened = true;
          },
          preferenceState: DomainPreferenceState(),
        ),
      ),
    ));
    await tester.tap(find.text('Sources (2)'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Unsafe'));
    await tester.pump();
    expect(opened, isFalse);
    await tester.tap(find.text('HTTP article'));
    await tester.pump();
    expect(opened, isTrue);
  });
}
