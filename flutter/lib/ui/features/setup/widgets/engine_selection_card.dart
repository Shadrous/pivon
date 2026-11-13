import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../../../../data/models/engine_setup_model.dart';

/// Picks a model path. `folder` is true for MLX models; `role` is `chat` or
/// `embedding`. Returns null when the user cancels.
typedef ModelPathPicker = Future<String?> Function({
  required bool folder,
  required String role,
});

Future<String?> pickModelPath({required bool folder, required String role}) {
  if (folder) return getDirectoryPath(confirmButtonText: 'Use this model');
  return openFile(acceptedTypeGroups: const [
    XTypeGroup(label: 'GGUF models', extensions: ['gguf']),
  ]).then((file) => file?.path);
}

/// Rust-backed operations the engine card needs.
class EngineSetupCallbacks {
  final Future<EngineSetup> Function() load;
  final Future<EngineSaveResult> Function(EngineSelection selection) save;
  final Future<EngineInstallStatus> Function(String engine) startInstall;
  final Future<EngineInstallStatus> Function(int operationId) pollInstall;
  final Future<EngineInstallStatus> Function(int operationId) cancelInstall;
  final ModelPathPicker pickModel;

  const EngineSetupCallbacks({
    required this.load,
    required this.save,
    required this.startInstall,
    required this.pollInstall,
    required this.cancelInstall,
    this.pickModel = pickModelPath,
  });
}

/// Engine and model selection shared by first-run Setup and Settings.
///
/// Compatibility is decided in Rust. When a selection cannot run, this card
/// prompts with Rust's reason and resolutions; it never saves an incompatible
/// selection and never installs an engine without explicit confirmation.
class EngineSelectionCard extends StatefulWidget {
  final EngineSetupCallbacks callbacks;

  /// Called after a selection was saved, with the saved chat engine kind.
  final void Function(String engineKind)? onSaved;
  final Duration installPollInterval;

  const EngineSelectionCard({
    super.key,
    required this.callbacks,
    this.onSaved,
    this.installPollInterval = const Duration(seconds: 1),
  });

  @override
  State<EngineSelectionCard> createState() => _EngineSelectionCardState();
}

class _EngineSelectionCardState extends State<EngineSelectionCard> {
  EngineSetup? _setup;
  EngineSelection? _draft;
  Object? _error;
  bool _loading = true;
  bool _saving = false;
  String? _message;
  EngineInstallStatus? _install;
  Object? _installError;
  Timer? _pollTimer;

  final _chatController = TextEditingController();
  final _embeddingController = TextEditingController();

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _pollTimer?.cancel();
    _chatController.dispose();
    _embeddingController.dispose();
    super.dispose();
  }

  Future<void> _load({bool keepDraft = false}) async {
    setState(() {
      _loading = !keepDraft;
      _error = null;
    });
    try {
      final setup = await widget.callbacks.load();
      if (!mounted) return;
      setState(() {
        _setup = setup;
        if (!keepDraft || _draft == null) _setDraft(setup.selection);
        _loading = false;
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _error = error;
        _loading = false;
      });
    }
  }

  void _setDraft(EngineSelection selection) {
    _draft = selection;
    _chatController.text = selection.chatModelPath;
    _embeddingController.text = selection.embeddingModelPath;
  }

  EngineSelection get _current => _draft!.copyWith(
        chatModelPath: _chatController.text.trim(),
        embeddingModelPath: _embeddingController.text.trim(),
      );

  Future<void> _save() async {
    final selection = _current;
    setState(() {
      _saving = true;
      _message = null;
    });
    try {
      final result = await widget.callbacks.save(selection);
      if (!mounted) return;
      setState(() => _saving = false);
      if (result.saved) {
        setState(() {
          _setDraft(result.selection);
          _message = 'Engine and models saved.';
        });
        widget.onSaved?.call(result.selection.kind);
        unawaited(_load(keepDraft: true));
      } else {
        await _showIssues(result.issues);
      }
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _message = 'Could not save: $error';
      });
    }
  }

  Future<void> _showIssues(List<EngineCompatibilityIssue> issues) async {
    if (issues.isEmpty) return;
    final choice =
        await showDialog<(EngineCompatibilityIssue, EngineResolution)>(
      context: context,
      builder: (context) => _IssuesDialog(issues: issues),
    );
    if (choice == null || !mounted) return;
    await _applyResolution(choice.$1, choice.$2);
  }

  Future<void> _applyResolution(
    EngineCompatibilityIssue issue,
    EngineResolution resolution,
  ) async {
    if (resolution.kind == 'choose_another_model') {
      await _pickModel(resolution.role ?? issue.role);
      return;
    }
    setState(() {
      _setDraft(resolution.applyTo(_current, issue.role));
      _message = 'Applied: ${resolution.description}. Review and save.';
    });
    final engine = resolution.engine;
    final option = engine == null ? null : _setup?.option(engine);
    if (option != null && option.needsInstall && option.install != null) {
      await _confirmInstall(option);
    }
  }

  Future<void> _pickModel(String role) async {
    final engine = role == 'embedding' ? _draft!.embeddingKind : _draft!.kind;
    final option = _setup?.option(engine);
    final folder = option?.modelSelection == 'folder';
    final path = await widget.callbacks.pickModel(folder: folder, role: role);
    if (path == null || !mounted) return;
    setState(() {
      if (role == 'embedding') {
        _embeddingController.text = path;
      } else {
        _chatController.text = path;
      }
    });
  }

  Future<void> _confirmInstall(EngineOption option) async {
    final install = option.install;
    if (install == null) return;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text('Install ${option.displayName}?'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text(
                'Piertanova will run these Homebrew commands to download and '
                'install the engine:'),
            const SizedBox(height: 8),
            for (final command in install.commands)
              SelectableText(command,
                  style: const TextStyle(fontFamily: 'monospace')),
            if (!install.prerequisitesMet) ...[
              const SizedBox(height: 12),
              Text(install.prerequisiteDetail ?? 'Prerequisites are missing.',
                  style: TextStyle(color: Theme.of(context).colorScheme.error)),
            ],
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('engine-install-confirm'),
            onPressed: install.prerequisitesMet
                ? () => Navigator.of(context).pop(true)
                : null,
            child: const Text('Install'),
          ),
        ],
      ),
    );
    if (confirmed == true && mounted) await _startInstall(option.kind);
  }

  Future<void> _startInstall(String engine) async {
    setState(() {
      _installError = null;
      _install = null;
    });
    try {
      final status = await widget.callbacks.startInstall(engine);
      if (!mounted) return;
      setState(() => _install = status);
      _schedulePoll();
    } catch (error) {
      if (!mounted) return;
      setState(() => _installError = error);
    }
  }

  void _schedulePoll() {
    _pollTimer?.cancel();
    final install = _install;
    if (install == null || install.isTerminal) return;
    _pollTimer = Timer(widget.installPollInterval, () async {
      try {
        final status = await widget.callbacks.pollInstall(install.operationId);
        if (!mounted) return;
        setState(() => _install = status);
        if (status.phase == EngineInstallPhase.completed) {
          await _load(keepDraft: true);
        } else {
          _schedulePoll();
        }
      } catch (error) {
        if (!mounted) return;
        setState(() => _installError = error);
      }
    });
  }

  Future<void> _cancelInstall() async {
    final install = _install;
    if (install == null) return;
    try {
      final status = await widget.callbacks.cancelInstall(install.operationId);
      if (!mounted) return;
      setState(() => _install = status);
      _schedulePoll();
    } catch (error) {
      if (!mounted) return;
      setState(() => _installError = error);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Card(
      key: const ValueKey('engine-selection-card'),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: _loading
            ? const Center(child: CircularProgressIndicator())
            : _error != null
                ? Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text('Could not read engine options: $_error',
                          style: TextStyle(color: theme.colorScheme.error)),
                      TextButton(onPressed: _load, child: const Text('Retry')),
                    ],
                  )
                : _buildBody(theme),
      ),
    );
  }

  Widget _buildBody(ThemeData theme) {
    final setup = _setup!;
    final draft = _draft!;
    final chatOption = setup.option(draft.kind);
    final embeddingOption = setup.option(draft.embeddingKind);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('Engine & models', style: theme.textTheme.titleMedium),
        const SizedBox(height: 4),
        Text(
          'Choose the engine that runs your models. You can change this later '
          'in Settings.',
          style: theme.textTheme.bodySmall,
        ),
        if (setup.issues.isNotEmpty) ...[
          const SizedBox(height: 12),
          _SavedIssuesBanner(
            issues: setup.issues,
            onResolve: () => _showIssues(setup.issues),
          ),
        ],
        const SizedBox(height: 12),
        Text('Chat engine', style: theme.textTheme.labelLarge),
        for (final option in setup.options) _engineTile(option, draft),
        if (_install != null || _installError != null) _installPanel(theme),
        const SizedBox(height: 12),
        _modelField(
          key: const ValueKey('engine-chat-model'),
          label: chatOption?.modelSelection == 'folder'
              ? 'Chat model folder'
              : chatOption?.modelSelection == 'name'
                  ? 'Chat model name or path'
                  : 'Chat model file (.gguf)',
          controller: _chatController,
          onPick: () => _pickModel('chat'),
        ),
        const SizedBox(height: 12),
        Row(
          children: [
            Text('Embedding engine', style: theme.textTheme.labelLarge),
            const SizedBox(width: 12),
            DropdownButton<String>(
              key: const ValueKey('engine-embedding-kind'),
              value: draft.embeddingKind,
              items: [
                for (final option in setup.options)
                  DropdownMenuItem(
                    value: option.kind,
                    enabled: option.available,
                    child: Text(option.displayName),
                  ),
              ],
              onChanged: (kind) {
                if (kind == null) return;
                setState(() => _draft = _current.copyWith(embeddingKind: kind));
              },
            ),
          ],
        ),
        _modelField(
          key: const ValueKey('engine-embedding-model'),
          label: embeddingOption?.modelSelection == 'folder'
              ? 'Embedding model folder (optional)'
              : 'Embedding model (optional)',
          controller: _embeddingController,
          onPick: () => _pickModel('embedding'),
        ),
        const SizedBox(height: 16),
        Row(
          children: [
            FilledButton(
              key: const ValueKey('engine-save'),
              onPressed: _saving ? null : _save,
              child: Text(_saving ? 'Checking…' : 'Save engine & models'),
            ),
            const SizedBox(width: 12),
            if (_message != null)
              Expanded(
                child: Text(_message!, style: theme.textTheme.bodySmall),
              ),
          ],
        ),
      ],
    );
  }

  Widget _engineTile(EngineOption option, EngineSelection draft) {
    final selected = option.kind == draft.kind;
    final status = !option.available
        ? 'Not available here'
        : option.installed == null
            ? 'External'
            : option.installed!
                ? 'Installed'
                : 'Not installed';
    return Card(
      key: ValueKey('engine-option-${option.kind}'),
      elevation: 0,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(8),
        side: BorderSide(
          color: selected
              ? Theme.of(context).colorScheme.primary
              : Theme.of(context).dividerColor,
        ),
      ),
      child: ListTile(
        enabled: option.available,
        leading: Icon(
          selected ? Icons.radio_button_checked : Icons.radio_button_unchecked,
        ),
        title: Text('${option.displayName}  ·  $status'),
        subtitle: Text(option.detail),
        onTap: option.available
            ? () =>
                setState(() => _draft = _current.copyWith(kind: option.kind))
            : null,
        trailing: option.needsInstall && option.install != null
            ? OutlinedButton(
                key: ValueKey('engine-install-${option.kind}'),
                onPressed: _install?.isTerminal == false
                    ? null
                    : () => _confirmInstall(option),
                child: const Text('Install…'),
              )
            : null,
      ),
    );
  }

  Widget _installPanel(ThemeData theme) {
    final install = _install;
    final lines = install?.logTail ?? const <String>[];
    final tail = lines.length > 6 ? lines.sublist(lines.length - 6) : lines;
    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (_installError != null)
            Text('Install failed to start: $_installError',
                style: TextStyle(color: theme.colorScheme.error)),
          if (install != null) ...[
            Text(switch (install.phase) {
              EngineInstallPhase.running =>
                'Installing… ${install.currentCommand ?? ''}',
              EngineInstallPhase.completed =>
                'Installed at ${install.installedPath ?? 'the default location'}.',
              EngineInstallPhase.failed =>
                'Install failed: ${install.error ?? 'unknown error'}',
              EngineInstallPhase.cancelled => 'Install cancelled.',
            }),
            if (tail.isNotEmpty)
              Container(
                margin: const EdgeInsets.only(top: 4),
                padding: const EdgeInsets.all(8),
                color: theme.colorScheme.surfaceContainerHighest,
                child: Text(tail.join('\n'),
                    style:
                        const TextStyle(fontFamily: 'monospace', fontSize: 11)),
              ),
            if (!install.isTerminal)
              TextButton(
                onPressed: _cancelInstall,
                child: const Text('Cancel install'),
              ),
          ],
        ],
      ),
    );
  }

  Widget _modelField({
    required Key key,
    required String label,
    required TextEditingController controller,
    required VoidCallback onPick,
  }) {
    return Row(
      children: [
        Expanded(
          child: TextField(
            key: key,
            controller: controller,
            decoration: InputDecoration(labelText: label),
          ),
        ),
        const SizedBox(width: 8),
        OutlinedButton(onPressed: onPick, child: const Text('Choose…')),
      ],
    );
  }
}

class _SavedIssuesBanner extends StatelessWidget {
  final List<EngineCompatibilityIssue> issues;
  final VoidCallback onResolve;

  const _SavedIssuesBanner({required this.issues, required this.onResolve});

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Container(
      key: const ValueKey('engine-saved-issues'),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: theme.colorScheme.errorContainer,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              issues.map((issue) => issue.reason).join('\n'),
              style: TextStyle(color: theme.colorScheme.onErrorContainer),
            ),
          ),
          TextButton(onPressed: onResolve, child: const Text('Resolve…')),
        ],
      ),
    );
  }
}

/// Lists each incompatibility with its reason and the resolutions Rust offers.
class _IssuesDialog extends StatelessWidget {
  final List<EngineCompatibilityIssue> issues;

  const _IssuesDialog({required this.issues});

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return AlertDialog(
      key: const ValueKey('engine-issues-dialog'),
      title: const Text('This selection can\'t run yet'),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final issue in issues) ...[
              Text(
                issue.role == 'embedding' ? 'Embedding model' : 'Chat model',
                style: theme.textTheme.labelLarge,
              ),
              const SizedBox(height: 4),
              Text(issue.reason),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final resolution in issue.resolutions)
                    OutlinedButton(
                      onPressed: () =>
                          Navigator.of(context).pop((issue, resolution)),
                      child: Text(_sentence(resolution.description)),
                    ),
                ],
              ),
              const SizedBox(height: 16),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Not now'),
        ),
      ],
    );
  }

  static String _sentence(String text) =>
      text.isEmpty ? text : text[0].toUpperCase() + text.substring(1);
}
