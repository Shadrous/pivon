import 'package:flutter/material.dart';
import '../../../../data/models/memory_record_model.dart';
import '../../../../data/models/storage_stats_model.dart';
import '../../../../data/services/rust_bridge_service.dart';
import 'memory_management.dart';
import 'full_backup_restore.dart';

abstract interface class DataPrivacyActions implements MemoryManagementActions {
  Future<StorageStatsModel> getStorageStats();

  Future<String> exportFullBackupJson();

  Future<void> openDataDirectory();

  Future<int> wipeVectorCache();

  Future<int> resetTrustScores();

  Future<void> clearAllSessions();
}

class RustDataPrivacyActions
    implements DataPrivacyActions, FullBackupRestoreActions {
  final RustBridgeService bridge;

  RustDataPrivacyActions({RustBridgeService? bridge})
      : bridge = bridge ?? RustBridgeService();

  @override
  Future<StorageStatsModel> getStorageStats() => bridge.getStorageStats();

  @override
  Future<String> exportFullBackupJson() => bridge.exportFullBackupJson();

  @override
  Future<int> validateBackupFile(String filePath) =>
      bridge.validateFullBackupFile(filePath);

  @override
  Future<int> restoreBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  }) =>
      bridge.restoreFullBackupFile(
        filePath: filePath,
        destructiveConfirmation: destructiveConfirmation,
      );

  @override
  Future<FullBackupOperationStatusModel> getBackupOperationStatus(
          int operationId) async =>
      FullBackupOperationStatusModel.fromJson(
          bridge.getFullBackupOperationStatusJson(operationId));

  @override
  Future<void> openDataDirectory() => bridge.openDataDirectory();

  @override
  Future<int> wipeVectorCache() => bridge.wipeVectorCache();

  @override
  Future<int> resetTrustScores() => bridge.resetTrustScores();

  @override
  Future<void> clearAllSessions() => bridge.clearAllSessions();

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
}

/// Settings sub-panel for data management, privacy, and full backups.
class DataPrivacySettingsView extends StatefulWidget {
  final DataPrivacyActions? actions;
  final FullBackupRestoreActions? backupRestoreActions;
  final BackupFilePicker? pickBackupFile;

  const DataPrivacySettingsView({
    super.key,
    this.actions,
    this.backupRestoreActions,
    this.pickBackupFile,
  });

  @override
  State<DataPrivacySettingsView> createState() =>
      _DataPrivacySettingsViewState();
}

class _DataPrivacySettingsViewState extends State<DataPrivacySettingsView> {
  late DataPrivacyActions _actions;
  StorageStatsModel _stats = const StorageStatsModel();
  bool _isLoading = true;
  String? _statsError;
  Key _memoryWidgetKey = UniqueKey();

  @override
  void initState() {
    super.initState();
    _actions = widget.actions ?? RustDataPrivacyActions();
    _loadStats();
  }

  @override
  void didUpdateWidget(covariant DataPrivacySettingsView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.actions != widget.actions) {
      _actions = widget.actions ?? RustDataPrivacyActions();
      _loadStats();
    }
  }

  Future<void> _loadStats() async {
    setState(() {
      _isLoading = true;
      _statsError = null;
    });
    try {
      final stats = await _actions.getStorageStats();
      if (mounted) {
        setState(() {
          _stats = stats;
          _isLoading = false;
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _statsError = 'Storage counts are unavailable: $error';
          _isLoading = false;
        });
      }
    }
  }

  void _showFeedback(String message, {bool isSuccess = true}) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(message,
            style: const TextStyle(fontSize: 12, fontFamily: 'monospace')),
        backgroundColor:
            isSuccess ? const Color(0xFF1E293B) : const Color(0xFF3F1D1D),
        duration: const Duration(seconds: 4),
        behavior: SnackBarBehavior.floating,
      ),
    );
  }

  Future<void> _exportBackup() async {
    try {
      final path = await _actions.exportFullBackupJson();
      _showFeedback('Full database backup exported to: $path');
    } catch (e) {
      _showFeedback('Backup failed: $e', isSuccess: false);
    }
  }

  Future<void> _showDeleteConfirmDialog() async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (_) => const _DeleteConversationsDialog(),
    );
    if (confirmed != true || !mounted) return;

    try {
      await _actions.clearAllSessions();
      if (mounted) setState(() => _memoryWidgetKey = UniqueKey());
      await _loadStats();
      _showFeedback('All conversation history wiped successfully.');
    } catch (error) {
      _showFeedback('Conversation wipe failed: $error', isSuccess: false);
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_isLoading) {
      return const Center(
        child: SizedBox(
          width: 24,
          height: 24,
          child: CircularProgressIndicator(
              strokeWidth: 2, color: Color(0xFF4A9EFF)),
        ),
      );
    }

    final actions = _actions;
    final FullBackupRestoreActions? defaultBackupRestoreActions =
        actions is FullBackupRestoreActions
            ? actions as FullBackupRestoreActions
            : null;
    final restoreActions =
        widget.backupRestoreActions ?? defaultBackupRestoreActions;

    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        Container(
          padding: const EdgeInsets.all(16),
          decoration: BoxDecoration(
            color: const Color(0xFF141414),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: const Color(0xFF222222)),
          ),
          child: MemoryManagementView(
            key: _memoryWidgetKey,
            actions: _actions,
            onChanged: _loadStats,
          ),
        ),
        const SizedBox(height: 20),

        // 1. Storage & Database Metrics Card
        _buildSectionHeader(
            'STORAGE & DATABASE FOOTPRINT', Icons.storage_rounded),
        const SizedBox(height: 8),
        Container(
          padding: const EdgeInsets.all(16),
          decoration: BoxDecoration(
            color: const Color(0xFF141414),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: const Color(0xFF222222)),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const Text(
                        'SQLite Local Database',
                        style: TextStyle(
                            fontWeight: FontWeight.bold,
                            fontSize: 13,
                            color: Colors.white),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        'data/db/piertanova.db',
                        style: TextStyle(
                            fontSize: 11,
                            fontFamily: 'monospace',
                            color: Colors.white.withValues(alpha: 0.5)),
                      ),
                    ],
                  ),
                  Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
                    decoration: BoxDecoration(
                      color: const Color(0xFF4A9EFF).withValues(alpha: 0.12),
                      borderRadius: BorderRadius.circular(4),
                      border: Border.all(
                          color:
                              const Color(0xFF4A9EFF).withValues(alpha: 0.3)),
                    ),
                    child: Text(
                      _statsError == null
                          ? _stats.formattedDatabaseSize
                          : 'Unavailable',
                      style: const TextStyle(
                        fontFamily: 'monospace',
                        fontWeight: FontWeight.bold,
                        fontSize: 12,
                        color: Color(0xFF4A9EFF),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 16),
              if (_statsError case final error?) ...[
                Text(error, style: const TextStyle(color: Color(0xFFEF4444))),
                TextButton.icon(
                  onPressed: _loadStats,
                  icon: const Icon(Icons.refresh, size: 16),
                  label: const Text('Retry storage counts'),
                ),
              ] else
                Wrap(
                  spacing: 10,
                  runSpacing: 10,
                  children: [
                    _buildMetricChip(
                        'Sessions',
                        '${_stats.sessionCount} active',
                        const Color(0xFF4A9EFF)),
                    _buildMetricChip(
                        'Messages',
                        '${_stats.messageCount} stored',
                        const Color(0xFF818CF8)),
                    _buildMetricChip(
                        'Summaries',
                        '${_stats.summaryCount} nodes',
                        const Color(0xFF34D399)),
                    _buildMetricChip(
                        'Memories',
                        '${_stats.memoryCount} records',
                        const Color(0xFFEC4899)),
                    _buildMetricChip('Chunks', '${_stats.chunkCount} indexed',
                        const Color(0xFFF59E0B)),
                    _buildMetricChip(
                        'Trust Graph',
                        '${_stats.trustDomainCount} domains',
                        const Color(0xFF22C55E)),
                    _buildMetricChip(
                        'Tasks',
                        '${_stats.scheduledTaskCount} jobs',
                        const Color(0xFFA78BFA)),
                  ],
                ),
            ],
          ),
        ),

        const SizedBox(height: 20),

        // 2. 1-Click Export & Portability Section
        _buildSectionHeader(
            'DATA PORTABILITY & BACKUP', Icons.file_download_outlined),
        const SizedBox(height: 8),
        Container(
          padding: const EdgeInsets.all(16),
          decoration: BoxDecoration(
            color: const Color(0xFF141414),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: const Color(0xFF222222)),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text(
                'Full System Archive',
                style: TextStyle(
                    fontWeight: FontWeight.bold,
                    fontSize: 13,
                    color: Colors.white),
              ),
              const SizedBox(height: 4),
              const Text(
                'Export a consistent v0.6.0 JSON snapshot of conversations and branches, summaries, saved memories and their scopes, trust statistics, scheduled tasks, and run history. Restore validates the selected file first and requires typing DELETE. Imported scheduled tasks stay disabled. Model files, external source files, indexed documents, and the vector cache are not included.',
                style: TextStyle(fontSize: 12, color: Color(0xFF8E8E93)),
              ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 10,
                runSpacing: 10,
                children: [
                  ElevatedButton.icon(
                    onPressed: _exportBackup,
                    icon: const Icon(Icons.archive_outlined, size: 16),
                    label: const Text('Export Full Backup (JSON)'),
                    style: ElevatedButton.styleFrom(
                      backgroundColor: const Color(0xFF1E293B),
                      foregroundColor: const Color(0xFF4A9EFF),
                      elevation: 0,
                      side: const BorderSide(color: Color(0xFF334155)),
                      shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(6)),
                    ),
                  ),
                  OutlinedButton.icon(
                    onPressed: _actions.openDataDirectory,
                    icon: const Icon(Icons.folder_open_outlined, size: 16),
                    label: const Text('Open App Data Folder'),
                    style: OutlinedButton.styleFrom(
                      foregroundColor: const Color(0xFFCCCCCC),
                      side: const BorderSide(color: Color(0xFF333333)),
                      shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(6)),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),

        if (restoreActions case final restoreActions?) ...[
          const SizedBox(height: 10),
          FullBackupRestorePanel(
            actions: restoreActions,
            pickBackupFile: widget.pickBackupFile ?? pickJsonBackupFile,
            onRestored: () {
              if (mounted) setState(() => _memoryWidgetKey = UniqueKey());
              _loadStats();
            },
          ),
        ],

        const SizedBox(height: 20),

        // 3. Danger Zone / Partition Maintenance
        _buildSectionHeader(
            'DANGER ZONE & MAINTENANCE', Icons.warning_amber_rounded,
            isDanger: true),
        const SizedBox(height: 8),
        Container(
          padding: const EdgeInsets.all(16),
          decoration: BoxDecoration(
            color: const Color(0xFF141414),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(
                color: const Color(0xFFEF4444).withValues(alpha: 0.3)),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _buildDangerRow(
                title: 'Clear Vector Store Cache',
                description:
                    'Deletes cached TurboVec binary index files from data/vectors/ without wiping database documents.',
                buttonText: 'Wipe Vector Cache',
                onPressed: () async {
                  final count = await _actions.wipeVectorCache();
                  await _loadStats();
                  _showFeedback('Cleared $count vector cache index file(s).');
                },
              ),
              const Divider(color: Color(0xFF222222), height: 24),
              _buildDangerRow(
                title: 'Reset Trust Graph to Curated Seeds',
                description:
                    'Restores the source trust graph to the default ~100 curated authoritative domain seeds.',
                buttonText: 'Reset Trust Graph',
                onPressed: () async {
                  await _actions.resetTrustScores();
                  await _loadStats();
                  _showFeedback(
                      'Source trust graph reset to curated defaults.');
                },
              ),
              const Divider(color: Color(0xFF222222), height: 24),
              _buildDangerRow(
                title: 'Wipe All Conversations',
                description:
                    'Permanently deletes sessions, message history, and conversation summaries. Global and project memories remain; session-scoped memories are removed with their session.',
                buttonText: 'Wipe Chat History',
                isCritical: true,
                onPressed: _showDeleteConfirmDialog,
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildSectionHeader(String title, IconData icon,
      {bool isDanger = false}) {
    return Row(
      children: [
        Icon(icon,
            size: 14,
            color:
                isDanger ? const Color(0xFFEF4444) : const Color(0xFF4A9EFF)),
        const SizedBox(width: 6),
        Text(
          title,
          style: TextStyle(
            fontSize: 11,
            fontWeight: FontWeight.bold,
            letterSpacing: 0.8,
            color: isDanger ? const Color(0xFFEF4444) : const Color(0xFF8E8E93),
          ),
        ),
      ],
    );
  }

  Widget _buildMetricChip(String label, String value, Color accent) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: const Color(0xFF1E1E1E),
        borderRadius: BorderRadius.circular(6),
        border: Border.all(color: const Color(0xFF2C2C2E)),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            '$label: ',
            style: const TextStyle(fontSize: 11, color: Color(0xFF9E9E9E)),
          ),
          Text(
            value,
            style: TextStyle(
              fontSize: 11,
              fontFamily: 'monospace',
              fontWeight: FontWeight.w600,
              color: accent,
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildDangerRow({
    required String title,
    required String description,
    required String buttonText,
    required VoidCallback onPressed,
    bool isCritical = false,
  }) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                title,
                style: const TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.bold,
                    color: Colors.white),
              ),
              const SizedBox(height: 2),
              Text(
                description,
                style: const TextStyle(fontSize: 11, color: Color(0xFF8E8E93)),
              ),
            ],
          ),
        ),
        const SizedBox(width: 16),
        OutlinedButton(
          onPressed: onPressed,
          style: OutlinedButton.styleFrom(
            foregroundColor:
                isCritical ? const Color(0xFFEF4444) : const Color(0xFFF59E0B),
            side: BorderSide(
              color: isCritical
                  ? const Color(0xFFEF4444).withValues(alpha: 0.5)
                  : const Color(0xFFF59E0B).withValues(alpha: 0.5),
            ),
            shape:
                RoundedRectangleBorder(borderRadius: BorderRadius.circular(6)),
          ),
          child: Text(buttonText,
              style:
                  const TextStyle(fontSize: 11, fontWeight: FontWeight.w600)),
        ),
      ],
    );
  }
}

class _DeleteConversationsDialog extends StatefulWidget {
  const _DeleteConversationsDialog();

  @override
  State<_DeleteConversationsDialog> createState() =>
      _DeleteConversationsDialogState();
}

class _DeleteConversationsDialogState
    extends State<_DeleteConversationsDialog> {
  late final TextEditingController _controller;
  bool _canDelete = false;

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
        key: const ValueKey('delete_conversations_dialog'),
        backgroundColor: const Color(0xFF121212),
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(12),
          side: BorderSide(
              color: const Color(0xFFEF4444).withValues(alpha: 0.4), width: 1),
        ),
        title: Row(
          children: const [
            Icon(Icons.warning_amber_rounded,
                color: Color(0xFFEF4444), size: 22),
            SizedBox(width: 8),
            Text(
              'Wipe All Conversations',
              style: TextStyle(
                  fontSize: 16,
                  fontWeight: FontWeight.bold,
                  color: Colors.white),
            ),
          ],
        ),
        content: SizedBox(
          width: 440,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text(
                'This action is irreversible. It deletes chat sessions, message trees, and conversation summaries. Global and project memories remain; memories scoped to a deleted session are removed, and other memories lose their conversation source link.',
                style: TextStyle(
                    fontSize: 13, color: Color(0xFF9E9E9E), height: 1.4),
              ),
              const SizedBox(height: 16),
              const Text(
                'Type DELETE below to confirm:',
                style: TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                    color: Color(0xFFE0E0E0)),
              ),
              const SizedBox(height: 8),
              TextField(
                key: const ValueKey('delete_conversations_input'),
                controller: _controller,
                autofocus: true,
                style: const TextStyle(
                    color: Colors.white, fontFamily: 'monospace', fontSize: 13),
                decoration: InputDecoration(
                  hintText: 'DELETE',
                  hintStyle: const TextStyle(color: Color(0xFF555555)),
                  filled: true,
                  fillColor: const Color(0xFF1E1E1E),
                  contentPadding:
                      const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(6),
                    borderSide: const BorderSide(color: Color(0xFF333333)),
                  ),
                  focusedBorder: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(6),
                    borderSide: const BorderSide(color: Color(0xFFEF4444)),
                  ),
                ),
                onChanged: (value) => setState(
                  () => _canDelete = value.trim() == 'DELETE',
                ),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('Cancel',
                style: TextStyle(color: Color(0xFF9E9E9E))),
          ),
          ElevatedButton(
            key: const ValueKey('delete_conversations_confirm'),
            onPressed:
                _canDelete ? () => Navigator.of(context).pop(true) : null,
            style: ElevatedButton.styleFrom(
              backgroundColor: const Color(0xFFEF4444),
              disabledBackgroundColor: const Color(0xFF331111),
              foregroundColor: Colors.white,
              disabledForegroundColor: const Color(0xFF774444),
              shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(6)),
            ),
            child: const Text('Permanently Wipe Data',
                style: TextStyle(fontWeight: FontWeight.bold)),
          ),
        ],
      );
}
