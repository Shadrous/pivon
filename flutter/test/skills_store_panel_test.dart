import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/skill_catalog_snapshot_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/repositories/skills_store_repository.dart';
import 'package:piertanova/ui/features/skills/widgets/skills_store_panel.dart';

class _SkillsRepository implements SkillsStoreRepository {
  SkillCatalogSnapshotModel snapshot = const SkillCatalogSnapshotModel(
    skills: [],
    sources: [],
  );
  int scans = 0;
  int installs = 0;
  int removals = 0;
  int failScans = 0;
  int failInstalls = 0;
  String installFailure = 'installer could not commit the skill';
  Completer<void>? installGate;

  @override
  Future<SkillCatalogSnapshotModel> scan() async {
    scans++;
    if (failScans > 0) {
      failScans--;
      throw StateError('permission denied');
    }
    return snapshot;
  }

  @override
  Future<void> install(SkillManifest skill) async {
    installs++;
    await installGate?.future;
    if (failInstalls > 0) {
      failInstalls--;
      throw StateError(installFailure);
    }
    snapshot = SkillCatalogSnapshotModel(
      skills: [
        _skill(
          installed: true,
          path: skill.installPath ?? 'C:/user-skills/${skill.name}',
        ),
      ],
      sources: snapshot.sources,
    );
  }

  @override
  Future<bool> remove(SkillManifest skill) async {
    removals++;
    snapshot = SkillCatalogSnapshotModel(
      skills: [_skill()],
      sources: snapshot.sources,
    );
    return true;
  }
}

SkillManifest _skill({
  bool installed = false,
  String path = 'C:/skills/notes-helper',
}) =>
    SkillManifest(
      name: 'notes-helper',
      displayName: 'Notes helper',
      version: '1.2.0',
      description: 'Summarizes selected local notes.',
      author: 'Piertanova community',
      tools: const ['read_file'],
      permissions: const ['filesystem.read'],
      riskLevel: 'low',
      verified: false,
      isInstalled: installed,
      installPath: installed ? path : null,
      installationRoot: installed ? 'C:/skills' : null,
      canRemove: installed,
      provenanceStatus: 'local-unverified',
    );

SkillCatalogSnapshotModel _snapshot({
  List<SkillManifest>? skills,
  List<SkillSourceStatusModel>? sources,
}) =>
    SkillCatalogSnapshotModel(
      skills: skills ?? [_skill()],
      sources: sources ??
          const [
            SkillSourceStatusModel(
              sourceId: 'user_skills',
              phase: SkillSourcePhase.available,
              discoveredCount: 1,
            ),
          ],
    );

Future<void> _pumpSkills(
  WidgetTester tester,
  _SkillsRepository repository, {
  double width = 760,
}) async {
  tester.view.physicalSize = Size(width, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(body: SkillsStorePanel(repository: repository)),
    ),
  );
  await tester.pump();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
      'unavailable and partial skill sources are clear while readable skills remain',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot(
        sources: const [
          SkillSourceStatusModel(
            sourceId: 'user_skills',
            phase: SkillSourcePhase.unavailable,
            discoveredCount: 0,
            error: r'Failed to read C:\Users\alice\.agents\skills',
          ),
          SkillSourceStatusModel(
            sourceId: 'workspace_skills',
            phase: SkillSourcePhase.partial,
            discoveredCount: 1,
            error: 'One manifest was invalid',
          ),
          SkillSourceStatusModel(
            sourceId: 'workspace_legacy',
            phase: SkillSourcePhase.missing,
            discoveredCount: 0,
          ),
        ],
      );
    await _pumpSkills(tester, repository);

    expect(find.text('Some skill folders are unavailable'), findsOneWidget);
    expect(find.textContaining('folder could not be read'), findsOneWidget);
    expect(find.textContaining(r'C:\Users\alice'), findsNothing);
    expect(find.text('Notes helper'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'skill operation failure is visible and Retry repeats the real action',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot()
      ..failInstalls = 1;
    await _pumpSkills(tester, repository);

    await tester.tap(find.text('Inspect'));
    await tester.pumpAndSettle();
    expect(find.text('1-Click Install'), findsOneWidget);
    await tester.tap(find.text('1-Click Install'));
    await tester.pumpAndSettle();

    expect(repository.installs, 1);
    expect(find.text('Skill action needs attention'), findsOneWidget);
    expect(find.text('Retry action'), findsOneWidget);
    await tester.tap(find.text('Retry action'));
    await tester.pumpAndSettle();

    expect(repository.installs, 2);
    expect(repository.scans, 2);
    expect(find.text('Installed'), findsOneWidget);
    expect(find.text('Skill action needs attention'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('initial scan failure is retryable and preserves a prior catalog',
      (tester) async {
    final repository = _SkillsRepository()..snapshot = _snapshot();
    await _pumpSkills(tester, repository);
    expect(find.text('Notes helper'), findsOneWidget);

    repository.failScans = 1;
    await tester.tap(find.byTooltip('Refresh skill list'));
    await tester.pumpAndSettle();
    expect(find.text('Skill list could not be refreshed'), findsOneWidget);
    expect(find.textContaining('last successful list'), findsOneWidget);
    expect(find.text('Notes helper'), findsOneWidget);

    await tester.tap(find.text('Retry scan'));
    await tester.pumpAndSettle();
    expect(repository.scans, 3);
    expect(find.text('Skill list could not be refreshed'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'empty skill folders report empty state and remain keyboard reachable',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot(
        skills: const [],
        sources: const [
          SkillSourceStatusModel(
            sourceId: 'user_skills',
            phase: SkillSourcePhase.missing,
            discoveredCount: 0,
          ),
          SkillSourceStatusModel(
            sourceId: 'workspace_skills',
            phase: SkillSourcePhase.missing,
            discoveredCount: 0,
          ),
          SkillSourceStatusModel(
            sourceId: 'workspace_legacy',
            phase: SkillSourcePhase.missing,
            discoveredCount: 0,
          ),
        ],
      );
    await _pumpSkills(tester, repository, width: 360);

    expect(find.text('Skill list is empty'), findsOneWidget);
    expect(find.textContaining('No skill folders have been created yet'),
        findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    expect(find.text('Rescan folders'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('empty partial catalog says entries may have been skipped',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot(
        skills: const [],
        sources: const [
          SkillSourceStatusModel(
            sourceId: 'workspace_skills',
            phase: SkillSourcePhase.partial,
            discoveredCount: 0,
            error: 'Some manifests were invalid',
          ),
        ],
      );
    await _pumpSkills(tester, repository);

    expect(find.text('Some skills could not be read'), findsOneWidget);
    expect(
        find.textContaining('No readable skills were found'), findsOneWidget);
    expect(find.textContaining('No skill folders have been created'),
        findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('install control cannot start two operations for the same skill',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot()
      ..installGate = Completer<void>();
    await _pumpSkills(tester, repository);

    await tester.tap(find.text('Inspect'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('1-Click Install'));
    await tester.pump();
    expect(repository.installs, 1);
    expect(find.text('Notes helper'), findsOneWidget);

    repository.installGate!.complete();
    await tester.pumpAndSettle();
    expect(repository.installs, 1);
    expect(repository.scans, 2);
  });

  testWidgets('removal is sent to the repository and the catalog refreshes',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot(skills: [_skill(installed: true)]);
    await _pumpSkills(tester, repository);

    await tester.tap(find.text('Inspect'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();

    expect(repository.removals, 1);
    expect(repository.scans, 2);
    expect(find.text('Available'), findsOneWidget);
    expect(find.text('Installed'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('skill action errors do not expose absolute local paths',
      (tester) async {
    final repository = _SkillsRepository()
      ..snapshot = _snapshot()
      ..failInstalls = 1
      ..installFailure =
          r'permission denied at C:\Users\hkuyg\private\skills\notes-helper';
    await _pumpSkills(tester, repository);

    await tester.tap(find.text('Inspect'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('1-Click Install'));
    await tester.pumpAndSettle();

    expect(
        find.textContaining('Could not install notes-helper.'), findsOneWidget);
    expect(find.textContaining('C:\\Users'), findsNothing);
    expect(find.textContaining('private\\skills'), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
