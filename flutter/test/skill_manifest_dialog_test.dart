import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/ui/features/skills/widgets/skill_manifest_dialog.dart';

void main() {
  testWidgets('renders untrusted provenance, source ref, hash, and unknown permissions',
      (tester) async {
    const skill = SkillManifest(
      name: 'nested-skill',
      version: '1.0.0',
      description: 'A skill with intentionally incomplete declarations.',
      tools: ['read_file'],
      permissions: [],
      riskLevel: 'low',
      verified: true,
      provenanceStatus: 'source-declared-unverified',
      contentHash: 'abc123',
      source: {
        'kind': 'repository',
        'repository': 'owner/repo',
        'reference': 'release-2',
      },
    );

    await tester.pumpWidget(
      const MaterialApp(
        home: Scaffold(
          body: SkillManifestDialog(skill: skill, onInstall: _noop),
        ),
      ),
    );

    expect(find.text('ASSESSED RISK: LOW'), findsOneWidget);
    expect(find.text('Provenance: source-declared-unverified'), findsOneWidget);
    expect(find.text('Source: Repository: owner/repo @ release-2'), findsOneWidget);
    expect(find.text('SHA-256: abc123'), findsOneWidget);
    expect(find.text('Unknown — this skill declares no permission metadata.'),
        findsOneWidget);
  });
}

void _noop() {}
