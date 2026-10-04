import 'package:flutter/material.dart';

import '../../../../data/models/memory_candidate_attempt_model.dart';
import '../../../../data/models/memory_record_model.dart';
import '../../../../data/services/rust_bridge_service.dart';

/// Rust-backed memory operations required by the management view.
abstract interface class MemoryManagementActions {
  Future<List<MemoryRecordModel>> listMemories();

  Future<MemoryRecordModel> updateMemory({
    required String id,
    required MemoryScopeModel scope,
    required String key,
    required String text,
  });

  Future<bool> forgetMemory({
    required String id,
    required MemoryScopeModel scope,
  });
}

abstract interface class ConversationMemoryCandidateActions
    implements MemoryManagementActions {
  Future<List<MemoryRecordModel>> listMemoryCandidates();

  Future<MemoryRecordModel> acceptMemoryCandidate({
    required String id,
    required MemoryScopeModel scope,
    String? correctedKey,
    String? correctedText,
    String? supersedesMemoryId,
  });

  Future<bool> rejectMemoryCandidate({required String id});

  Future<List<MemoryCandidateAttemptStatusModel>>
      listRecentMemoryCandidateAttempts();

  bool get conversationMemoryLearningEnabled;

  Future<void> setConversationMemoryLearningEnabled(bool enabled);
}

class RustMemoryManagementActions
    implements MemoryManagementActions, ConversationMemoryCandidateActions {
  final RustBridgeService bridge;

  RustMemoryManagementActions({RustBridgeService? bridge})
      : bridge = bridge ?? RustBridgeService();

  @override
  Future<List<MemoryRecordModel>> listMemories() => bridge.listMemories();

  @override
  Future<MemoryRecordModel> updateMemory({
    required String id,
    required MemoryScopeModel scope,
    required String key,
    required String text,
  }) =>
      bridge.updateMemory(id: id, scope: scope, key: key, text: text);

  @override
  Future<bool> forgetMemory({
    required String id,
    required MemoryScopeModel scope,
  }) =>
      bridge.forgetMemory(id: id, scope: scope);

  @override
  Future<List<MemoryRecordModel>> listMemoryCandidates() =>
      bridge.listMemoryCandidates();

  @override
  Future<MemoryRecordModel> acceptMemoryCandidate({
    required String id,
    required MemoryScopeModel scope,
    String? correctedKey,
    String? correctedText,
    String? supersedesMemoryId,
  }) =>
      bridge.acceptMemoryCandidate(
        id: id,
        scope: scope,
        correctedKey: correctedKey,
        correctedText: correctedText,
        supersedesMemoryId: supersedesMemoryId,
      );

  @override
  Future<bool> rejectMemoryCandidate({required String id}) =>
      bridge.rejectMemoryCandidate(id: id);

  @override
  Future<List<MemoryCandidateAttemptStatusModel>>
      listRecentMemoryCandidateAttempts() =>
          bridge.listRecentMemoryCandidateAttempts();

  @override
  bool get conversationMemoryLearningEnabled =>
      bridge.conversationMemoryLearningEnabled;

  @override
  Future<void> setConversationMemoryLearningEnabled(bool enabled) =>
      bridge.setConversationMemoryLearningEnabled(enabled);
}

/// Inspect, edit and forget explicit memories in the Rust-owned store.
class MemoryManagementView extends StatefulWidget {
  final MemoryManagementActions? actions;
  final Future<void> Function()? onChanged;

  const MemoryManagementView({super.key, this.actions, this.onChanged});

  @override
  State<MemoryManagementView> createState() => _MemoryManagementViewState();
}

class _MemoryManagementViewState extends State<MemoryManagementView> {
  late MemoryManagementActions _actions;
  List<MemoryRecordModel> _memories = const [];
  List<MemoryRecordModel> _candidates = const [];
  List<MemoryCandidateAttemptStatusModel> _attempts = const [];
  final Map<String, String?> _supersedesByCandidateId = {};
  bool _learningEnabled = false;
  bool _savingLearning = false;
  bool _loading = true;
  int _requestGeneration = 0;
  String? _error;
  String? _reviewError;
  String? _status;
  String? _pendingMemoryId;

  ConversationMemoryCandidateActions? get _candidateActions =>
      _actions is ConversationMemoryCandidateActions
          ? _actions as ConversationMemoryCandidateActions
          : null;

  @override
  void initState() {
    super.initState();
    _actions = widget.actions ?? RustMemoryManagementActions();
    _load();
  }

  @override
  void didUpdateWidget(covariant MemoryManagementView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.actions != widget.actions && widget.actions != null) {
      _actions = widget.actions!;
      _load();
    }
  }

  Future<void> _load() async {
    final generation = ++_requestGeneration;
    setState(() {
      _loading = true;
      _error = null;
      _reviewError = null;
      _status = null;
      _candidates = const [];
      _attempts = const [];
    });
    try {
      final memories = await _actions.listMemories();
      if (mounted && generation == _requestGeneration) {
        setState(() {
          _memories =
              memories.where((memory) => memory.state == 'confirmed').toList();
        });
      }
    } catch (error) {
      if (mounted && generation == _requestGeneration) {
        setState(() {
          _error = 'Could not load saved memories: $error';
          _loading = false;
        });
      }
    }

    final candidateActions = _candidateActions;
    if (candidateActions == null) {
      if (mounted && generation == _requestGeneration) {
        setState(() => _loading = false);
      }
      return;
    }
    try {
      final candidates = await candidateActions.listMemoryCandidates();
      final attempts =
          await candidateActions.listRecentMemoryCandidateAttempts();
      final learningEnabled =
          candidateActions.conversationMemoryLearningEnabled;
      if (mounted && generation == _requestGeneration) {
        setState(() {
          _candidates = candidates;
          _attempts = attempts;
          _learningEnabled = learningEnabled;
          _loading = false;
          _reviewError = null;
        });
      }
    } catch (error) {
      if (mounted && generation == _requestGeneration) {
        setState(() {
          _reviewError = 'Could not load memory review status: $error';
          _loading = false;
        });
      }
    }
  }

  Future<void> _setLearningEnabled(bool enabled) async {
    final candidateActions = _candidateActions;
    if (candidateActions == null) return;
    setState(() {
      _savingLearning = true;
      _reviewError = null;
    });
    try {
      await candidateActions.setConversationMemoryLearningEnabled(enabled);
      if (!mounted) return;
      setState(() {
        _learningEnabled = enabled;
        _status = enabled
            ? 'Conversation memory suggestions enabled.'
            : 'Conversation memory suggestions disabled.';
      });
    } catch (error) {
      if (mounted) {
        setState(() =>
            _reviewError = 'Could not save memory learning setting: $error');
      }
    } finally {
      if (mounted) setState(() => _savingLearning = false);
    }
  }

  Future<void> _acceptCandidate(MemoryRecordModel candidate,
      {String? correctedKey, String? correctedText}) async {
    final candidateActions = _candidateActions;
    if (candidateActions == null) return;
    setState(() {
      _pendingMemoryId = candidate.id;
      _reviewError = null;
    });
    try {
      await candidateActions.acceptMemoryCandidate(
        id: candidate.id,
        scope: candidate.scope,
        correctedKey: correctedKey,
        correctedText: correctedText,
        supersedesMemoryId: _supersedesByCandidateId[candidate.id],
      );
      if (!mounted) return;
      await _load();
      await widget.onChanged?.call();
      if (mounted) setState(() => _status = 'Memory suggestion confirmed.');
    } catch (error) {
      if (mounted) {
        setState(
            () => _reviewError = 'Could not confirm memory suggestion: $error');
      }
    } finally {
      if (mounted) setState(() => _pendingMemoryId = null);
    }
  }

  Future<void> _correctCandidate(MemoryRecordModel candidate) async {
    final correction = await showDialog<Map<String, String>>(
      context: context,
      builder: (_) => _EditMemoryDialog(
        memory: candidate,
        title: 'Correct memory suggestion',
        saveLabel: 'Confirm corrected memory',
      ),
    );
    if (correction == null || !mounted) return;
    await _acceptCandidate(
      candidate,
      correctedKey: correction['key'],
      correctedText: correction['text'],
    );
  }

  Future<void> _rejectCandidate(MemoryRecordModel candidate) async {
    final candidateActions = _candidateActions;
    if (candidateActions == null) return;
    setState(() {
      _pendingMemoryId = candidate.id;
      _reviewError = null;
    });
    try {
      if (!await candidateActions.rejectMemoryCandidate(id: candidate.id)) {
        throw StateError('Rust did not find this pending suggestion');
      }
      if (!mounted) return;
      await _load();
      if (mounted) setState(() => _status = 'Memory suggestion rejected.');
    } catch (error) {
      if (mounted) {
        setState(
            () => _reviewError = 'Could not reject memory suggestion: $error');
      }
    } finally {
      if (mounted) setState(() => _pendingMemoryId = null);
    }
  }

  Future<void> _edit(MemoryRecordModel memory) async {
    final edit = await showDialog<Map<String, String>>(
      context: context,
      builder: (_) => _EditMemoryDialog(memory: memory),
    );
    if (edit == null || !mounted) return;

    setState(() {
      _pendingMemoryId = memory.id;
      _error = null;
      _status = null;
    });
    try {
      await _actions.updateMemory(
        id: memory.id,
        scope: memory.scope,
        key: edit['key']!,
        text: edit['text']!,
      );
      if (!mounted) return;
      await _load();
      await widget.onChanged?.call();
      if (mounted) setState(() => _status = 'Memory updated.');
    } catch (error) {
      final message = 'Could not update memory: $error';
      if (mounted) {
        await _load();
        if (mounted) setState(() => _error = message);
      }
    } finally {
      if (mounted) setState(() => _pendingMemoryId = null);
    }
  }

  Future<void> _forget(MemoryRecordModel memory) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (_) => _ForgetMemoryDialog(memory: memory),
    );
    if (confirmed != true || !mounted) return;

    setState(() {
      _pendingMemoryId = memory.id;
      _error = null;
      _status = null;
    });
    try {
      final forgotten = await _actions.forgetMemory(
        id: memory.id,
        scope: memory.scope,
      );
      if (!forgotten) throw StateError('Rust did not find this memory');
      if (!mounted) return;
      await _load();
      await widget.onChanged?.call();
      if (mounted) setState(() => _status = 'Memory forgotten.');
    } catch (error) {
      // A store may report a cleanup uncertainty after its content was erased.
      // Refresh so the visible list reflects the durable state.
      if (mounted) {
        await _load();
        if (mounted) setState(() => _error = 'Could not forget memory: $error');
      }
    } finally {
      if (mounted) setState(() => _pendingMemoryId = null);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(
                'SAVED MEMORIES',
                style: TextStyle(
                    color: Color(0xFF4A9EFF),
                    fontSize: 12,
                    fontWeight: FontWeight.bold,
                    letterSpacing: 1.1),
              ),
            ),
            IconButton(
              key: const ValueKey('memory_refresh'),
              tooltip: 'Refresh saved memories',
              onPressed: _loading ? null : _load,
              icon: const Icon(Icons.refresh, size: 18),
            ),
          ],
        ),
        const Text(
          'Saved memories are stored separately from conversation history. Editing or forgetting a memory changes future recall; it does not erase the chat that supplied it.',
          style: TextStyle(color: Color(0xFF9E9E9E), fontSize: 12, height: 1.4),
        ),
        const SizedBox(height: 10),
        if (_status != null)
          Semantics(
            liveRegion: true,
            child: Text(_status!,
                key: const ValueKey('memory_status'),
                style: const TextStyle(color: Color(0xFF34D399))),
          ),
        if (_error != null) ...[
          Text(_error!,
              key: const ValueKey('memory_error'),
              style: const TextStyle(color: Color(0xFFEF4444))),
          TextButton.icon(
            onPressed: _load,
            icon: const Icon(Icons.refresh),
            label: const Text('Retry'),
          ),
        ],
        if (_loading)
          const Padding(
            padding: EdgeInsets.all(16),
            child: Center(child: CircularProgressIndicator(strokeWidth: 2)),
          )
        else if (_error == null && _memories.isEmpty)
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 14),
            child: Text('No saved memories.',
                style: TextStyle(color: Color(0xFF9E9E9E))),
          )
        else if (_error == null)
          ..._memories.map(_buildMemoryCard),
        if (_candidateActions != null) ...[
          const SizedBox(height: 20),
          const Text(
            'CONVERSATION SUGGESTIONS',
            style: TextStyle(
                color: Color(0xFF4A9EFF),
                fontSize: 12,
                fontWeight: FontWeight.bold,
                letterSpacing: 1.1),
          ),
          const SizedBox(height: 6),
          SwitchListTile(
            key: const ValueKey('conversation_memory_learning_toggle'),
            contentPadding: EdgeInsets.zero,
            value: _learningEnabled,
            onChanged: _savingLearning || _loading ? null : _setLearningEnabled,
            title: const Text('Suggest memories from completed conversations'),
            subtitle: const Text(
                'Off by default. Suggestions stay private and are never used until you confirm them.'),
          ),
          if (_reviewError != null)
            Text(_reviewError!,
                key: const ValueKey('memory_review_error'),
                style: const TextStyle(color: Color(0xFFEF4444))),
          if (_attempts.isNotEmpty) ...[
            const SizedBox(height: 8),
            for (final attempt in _attempts)
              Padding(
                padding: const EdgeInsets.only(bottom: 5),
                child: Text(
                  '${attempt.label} Source message ${attempt.sourceMessageId}.',
                  key: ValueKey('memory_attempt_${attempt.sourceMessageId}'),
                  style: TextStyle(
                    color: attempt.state == MemoryCandidateAttemptState.failed
                        ? const Color(0xFFEF4444)
                        : const Color(0xFF9E9E9E),
                    fontSize: 12,
                  ),
                ),
              ),
          ],
          if (_candidates.isEmpty && _reviewError == null && !_loading)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 12),
              child: Text('No memory suggestions need review.',
                  style: TextStyle(color: Color(0xFF9E9E9E))),
            )
          else if (_reviewError == null)
            ..._candidates.map(_buildCandidateCard),
        ],
      ],
    );
  }

  Widget _buildCandidateCard(MemoryRecordModel candidate) {
    final pending = _pendingMemoryId == candidate.id;
    final replacements =
        _memories.where((memory) => memory.scope == candidate.scope).toList();
    return Container(
      key: ValueKey('memory_candidate_${candidate.id}'),
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: const Color(0xFF141414),
        border: Border.all(color: const Color(0xFF4A9EFF)),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(candidate.key ?? 'Suggested memory',
              style: const TextStyle(
                  color: Colors.white, fontWeight: FontWeight.w600)),
          const SizedBox(height: 6),
          SelectableText(candidate.text ?? '[No suggestion text]'),
          const SizedBox(height: 6),
          Text('From message ${candidate.sourceMessageId ?? 'unknown'}',
              style: const TextStyle(color: Color(0xFF9E9E9E), fontSize: 11)),
          if (replacements.isNotEmpty)
            DropdownButton<String?>(
              key: ValueKey('memory_supersedes_${candidate.id}'),
              value: _supersedesByCandidateId[candidate.id],
              hint: const Text('Supersedes no saved memory'),
              isExpanded: true,
              items: [
                const DropdownMenuItem<String?>(
                    value: null, child: Text('Supersedes no saved memory')),
                ...replacements.map((memory) => DropdownMenuItem<String?>(
                      value: memory.id,
                      child:
                          Text('Replaces ${memory.key ?? 'Untitled memory'}'),
                    )),
              ],
              onChanged: pending
                  ? null
                  : (id) => setState(
                      () => _supersedesByCandidateId[candidate.id] = id),
            ),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton(
                key: ValueKey('memory_candidate_reject_${candidate.id}'),
                onPressed: pending ? null : () => _rejectCandidate(candidate),
                child: const Text('Reject'),
              ),
              TextButton(
                key: ValueKey('memory_candidate_correct_${candidate.id}'),
                onPressed: pending ? null : () => _correctCandidate(candidate),
                child: const Text('Correct'),
              ),
              ElevatedButton(
                key: ValueKey('memory_candidate_accept_${candidate.id}'),
                onPressed: pending ? null : () => _acceptCandidate(candidate),
                child: const Text('Confirm'),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildMemoryCard(MemoryRecordModel memory) {
    final pending = _pendingMemoryId == memory.id;
    final created = DateTime.fromMillisecondsSinceEpoch(
      memory.createdAt * 1000,
      isUtc: true,
    ).toLocal();
    return Container(
      key: ValueKey('memory_${memory.id}'),
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: const Color(0xFF141414),
        border: Border.all(color: const Color(0xFF292929)),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(memory.key ?? 'Untitled memory',
                    style: const TextStyle(
                        color: Colors.white, fontWeight: FontWeight.w600)),
              ),
              Text(memory.state,
                  style:
                      const TextStyle(color: Color(0xFF9E9E9E), fontSize: 11)),
            ],
          ),
          const SizedBox(height: 6),
          SelectableText(memory.text ?? '[No active memory text]',
              style: const TextStyle(color: Color(0xFFE0E0E0), height: 1.35)),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              _metadataChip(memory.scope.label),
              _metadataChip(memory.provenanceLabel),
              _metadataChip(memory.sourceLabel),
              _metadataChip('Created ${_formatDate(created)}'),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton.icon(
                key: ValueKey('memory_edit_${memory.id}'),
                onPressed: pending ? null : () => _edit(memory),
                icon: const Icon(Icons.edit_outlined, size: 16),
                label: const Text('Edit'),
              ),
              TextButton.icon(
                key: ValueKey('memory_forget_${memory.id}'),
                onPressed: pending ? null : () => _forget(memory),
                icon: const Icon(Icons.delete_outline, size: 16),
                label: const Text('Forget'),
                style: TextButton.styleFrom(
                    foregroundColor: const Color(0xFFEF4444)),
              ),
              if (pending)
                const Padding(
                  padding: EdgeInsets.only(left: 8),
                  child: SizedBox(
                    width: 16,
                    height: 16,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _metadataChip(String label) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
        decoration: BoxDecoration(
          color: const Color(0xFF1E293B),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Text(label,
            style: const TextStyle(color: Color(0xFFB8C9DE), fontSize: 10)),
      );

  String _formatDate(DateTime value) =>
      '${value.year.toString().padLeft(4, '0')}-${value.month.toString().padLeft(2, '0')}-${value.day.toString().padLeft(2, '0')}';
}

class _EditMemoryDialog extends StatefulWidget {
  final MemoryRecordModel memory;
  final String title;
  final String saveLabel;

  const _EditMemoryDialog({
    required this.memory,
    this.title = 'Edit saved memory',
    this.saveLabel = 'Save memory',
  });

  @override
  State<_EditMemoryDialog> createState() => _EditMemoryDialogState();
}

class _EditMemoryDialogState extends State<_EditMemoryDialog> {
  late final TextEditingController _keyController;
  late final TextEditingController _textController;
  final _formKey = GlobalKey<FormState>();

  @override
  void initState() {
    super.initState();
    _keyController = TextEditingController(text: widget.memory.key ?? '');
    _textController = TextEditingController(text: widget.memory.text ?? '');
  }

  @override
  void dispose() {
    _keyController.dispose();
    _textController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
        key: const ValueKey('memory_edit_dialog'),
        title: Text(widget.title),
        content: SizedBox(
          width: 440,
          child: Form(
            key: _formKey,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                TextFormField(
                  key: const ValueKey('memory_edit_key'),
                  controller: _keyController,
                  autofocus: true,
                  decoration: const InputDecoration(labelText: 'Label'),
                  validator: (value) => value == null || value.trim().isEmpty
                      ? 'Enter a label'
                      : null,
                ),
                const SizedBox(height: 12),
                TextFormField(
                  key: const ValueKey('memory_edit_text'),
                  controller: _textController,
                  minLines: 2,
                  maxLines: 6,
                  decoration: const InputDecoration(labelText: 'Memory'),
                  validator: (value) => value == null || value.trim().isEmpty
                      ? 'Enter the memory text'
                      : null,
                ),
                const SizedBox(height: 12),
                Align(
                  alignment: Alignment.centerLeft,
                  child: Text('Scope stays ${widget.memory.scope.label}.',
                      style: const TextStyle(color: Color(0xFF9E9E9E))),
                ),
              ],
            ),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          ElevatedButton(
            key: const ValueKey('memory_edit_save'),
            onPressed: () {
              if (_formKey.currentState?.validate() ?? false) {
                Navigator.pop(context, {
                  'key': _keyController.text.trim(),
                  'text': _textController.text.trim(),
                });
              }
            },
            child: Text(widget.saveLabel),
          ),
        ],
      );
}

class _ForgetMemoryDialog extends StatefulWidget {
  final MemoryRecordModel memory;

  const _ForgetMemoryDialog({required this.memory});

  @override
  State<_ForgetMemoryDialog> createState() => _ForgetMemoryDialogState();
}

class _ForgetMemoryDialogState extends State<_ForgetMemoryDialog> {
  late final TextEditingController _controller;
  bool _canForget = false;

  @override
  void initState() {
    super.initState();
    _controller = TextEditingController();
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
        key: const ValueKey('memory_forget_dialog'),
        title: const Text('Forget this memory?'),
        content: SizedBox(
          width: 440,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                '“${widget.memory.key ?? 'Untitled'}” will no longer be available to future replies. Its conversation history remains. This affects the ${widget.memory.scope.label} memory only.',
              ),
              const SizedBox(height: 14),
              const Text('Type FORGET to confirm.'),
              TextField(
                key: const ValueKey('memory_forget_input'),
                controller: _controller,
                onChanged: (value) => setState(
                  () => _canForget = value.trim() == 'FORGET',
                ),
                decoration: const InputDecoration(hintText: 'FORGET'),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Cancel'),
          ),
          ElevatedButton(
            key: const ValueKey('memory_forget_confirm'),
            onPressed: _canForget ? () => Navigator.pop(context, true) : null,
            style: ElevatedButton.styleFrom(
                backgroundColor: const Color(0xFFEF4444)),
            child: const Text('Forget memory'),
          ),
        ],
      );
}
