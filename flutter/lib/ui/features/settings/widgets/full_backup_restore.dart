import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:path/path.dart' as path_util;

abstract interface class FullBackupRestoreActions {
  Future<int> validateBackupFile(String filePath);

  Future<int> restoreBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  });

  Future<FullBackupOperationStatusModel> getBackupOperationStatus(
      int operationId);
}

typedef BackupFilePicker = Future<String?> Function();

class FullBackupOperationStatusModel {
  final int operationId;
  final String kind;
  final String phase;
  final String message;
  final String? resultJson;
  final String? errorMessage;

  const FullBackupOperationStatusModel({
    required this.operationId,
    required this.kind,
    required this.phase,
    required this.message,
    this.resultJson,
    this.errorMessage,
  });

  factory FullBackupOperationStatusModel.fromJson(Map<String, dynamic> json) {
    final operationId = json['operation_id'];
    final kind = json['kind'];
    final phase = json['phase'];
    final message = json['message'];
    if (operationId is! num ||
        kind is! String ||
        phase is! String ||
        message is! String) {
      throw const FormatException('Invalid backup operation status');
    }
    return FullBackupOperationStatusModel(
      operationId: operationId.toInt(),
      kind: kind,
      phase: phase,
      message: message,
      resultJson: json['result_json'] as String?,
      errorMessage: json['error_message'] as String?,
    );
  }
}

class FullBackupValidationReport {
  final String sourceVersion;
  final int sessionCount;
  final int messageCount;
  final int summaryCount;
  final int trustDomainCount;
  final int scheduledTaskCount;
  final int scheduledTaskRunCount;
  final int explicitMemoryCount;
  final int explicitMemoryRevisionCount;

  const FullBackupValidationReport({
    required this.sourceVersion,
    required this.sessionCount,
    required this.messageCount,
    required this.summaryCount,
    required this.trustDomainCount,
    required this.scheduledTaskCount,
    required this.scheduledTaskRunCount,
    required this.explicitMemoryCount,
    required this.explicitMemoryRevisionCount,
  });

  factory FullBackupValidationReport.fromJson(Map<String, dynamic> json) =>
      FullBackupValidationReport(
        sourceVersion: _requiredString(json, 'source_version'),
        sessionCount: _requiredCount(json, 'session_count'),
        messageCount: _requiredCount(json, 'message_count'),
        summaryCount: _requiredCount(json, 'summary_count'),
        trustDomainCount: _requiredCount(json, 'trust_domain_count'),
        scheduledTaskCount: _requiredCount(json, 'scheduled_task_count'),
        scheduledTaskRunCount: _requiredCount(json, 'scheduled_task_run_count'),
        explicitMemoryCount: _requiredCount(json, 'explicit_memory_count'),
        explicitMemoryRevisionCount:
            _requiredCount(json, 'explicit_memory_revision_count'),
      );
}

class FullBackupRestoreReport extends FullBackupValidationReport {
  final bool migratedFromLegacy;
  final int disabledTaskCount;
  final bool vectorCacheIncluded;

  const FullBackupRestoreReport({
    required super.sourceVersion,
    required super.sessionCount,
    required super.messageCount,
    required super.summaryCount,
    required super.trustDomainCount,
    required super.scheduledTaskCount,
    required super.scheduledTaskRunCount,
    required super.explicitMemoryCount,
    required super.explicitMemoryRevisionCount,
    required this.migratedFromLegacy,
    required this.disabledTaskCount,
    required this.vectorCacheIncluded,
  });

  factory FullBackupRestoreReport.fromJson(Map<String, dynamic> json) =>
      FullBackupRestoreReport(
        sourceVersion: _requiredString(json, 'source_version'),
        sessionCount: _requiredCount(json, 'session_count'),
        messageCount: _requiredCount(json, 'message_count'),
        summaryCount: _requiredCount(json, 'summary_count'),
        trustDomainCount: _requiredCount(json, 'trust_domain_count'),
        scheduledTaskCount: _requiredCount(json, 'scheduled_task_count'),
        scheduledTaskRunCount: _requiredCount(json, 'scheduled_task_run_count'),
        explicitMemoryCount: _requiredCount(json, 'explicit_memory_count'),
        explicitMemoryRevisionCount:
            _requiredCount(json, 'explicit_memory_revision_count'),
        migratedFromLegacy: _requiredBool(json, 'migrated_from_legacy'),
        disabledTaskCount: _requiredCount(json, 'disabled_task_count'),
        vectorCacheIncluded: _requiredBool(json, 'vector_cache_included'),
      );
}

/// Backup validation and restore controls. A file picker and typed bridge
/// operations are injected so the UI can be tested without native dialogs.
class FullBackupRestorePanel extends StatefulWidget {
  final FullBackupRestoreActions actions;
  final BackupFilePicker pickBackupFile;
  final VoidCallback? onRestored;

  const FullBackupRestorePanel({
    super.key,
    required this.actions,
    this.pickBackupFile = pickJsonBackupFile,
    this.onRestored,
  });

  @override
  State<FullBackupRestorePanel> createState() => _FullBackupRestorePanelState();
}

Future<String?> pickJsonBackupFile() async {
  const group = XTypeGroup(label: 'JSON backup', extensions: ['json']);
  final file = await openFile(acceptedTypeGroups: [group]);
  return file?.path;
}

class _FullBackupRestorePanelState extends State<FullBackupRestorePanel> {
  String? _selectedPath;
  FullBackupValidationReport? _validation;
  FullBackupRestoreReport? _restoreReport;
  String? _phase;
  String? _phaseMessage;
  String? _errorMessage;
  String? _failedOperationKind;
  bool _isPickingFile = false;
  bool _isConfirmingRestore = false;
  bool _isBusy = false;
  bool _committedNeedsRefresh = false;

  Future<void> _chooseBackup() async {
    if (_isPickingFile ||
        _isConfirmingRestore ||
        _isBusy ||
        _committedNeedsRefresh) {
      return;
    }
    setState(() => _isPickingFile = true);
    try {
      final selected = await widget.pickBackupFile();
      if (!mounted || selected == null || selected.isEmpty) return;
      setState(() {
        _selectedPath = selected;
        _validation = null;
        _restoreReport = null;
        _phase = null;
        _phaseMessage = null;
        _errorMessage = null;
        _failedOperationKind = null;
      });
      await _validateSelected();
    } catch (error) {
      if (mounted) {
        setState(() {
          _errorMessage = 'Could not select or validate the backup: $error';
          _failedOperationKind = 'validate';
        });
      }
    } finally {
      if (mounted) setState(() => _isPickingFile = false);
    }
  }

  Future<void> _validateSelected() async {
    final selected = _selectedPath;
    if (selected == null || _isBusy || _committedNeedsRefresh) return;
    setState(() {
      _isBusy = true;
      _phase = 'validating';
      _phaseMessage = 'Checking the selected backup';
      _errorMessage = null;
      _failedOperationKind = null;
    });
    try {
      final status = await _runOperation(
        expectedKind: 'validate',
        start: () => widget.actions.validateBackupFile(selected),
      );
      final report = FullBackupValidationReport.fromJson(_decodeResult(status));
      if (mounted) {
        setState(() {
          _validation = report;
          _restoreReport = null;
          _phase = 'completed';
          _phaseMessage = status.message;
        });
      }
    } catch (error) {
      _showFailure(error, 'validate');
    } finally {
      if (mounted) setState(() => _isBusy = false);
    }
  }

  Future<void> _confirmRestore() async {
    final selected = _selectedPath;
    if (selected == null ||
        _validation == null ||
        _isBusy ||
        _isPickingFile ||
        _isConfirmingRestore ||
        _committedNeedsRefresh) {
      return;
    }
    setState(() => _isConfirmingRestore = true);
    final confirmation = await showDialog<String>(
      context: context,
      builder: (_) => const _RestoreConfirmationDialog(),
    );
    if (!mounted) return;
    if (confirmation == null) {
      setState(() => _isConfirmingRestore = false);
      return;
    }
    setState(() {
      _isConfirmingRestore = false;
      _isBusy = true;
      _phase = 'validating';
      _phaseMessage = 'Checking the selected backup';
      _errorMessage = null;
      _failedOperationKind = null;
    });
    try {
      final status = await _runOperation(
        expectedKind: 'restore',
        start: () => widget.actions.restoreBackupFile(
          filePath: selected,
          destructiveConfirmation: confirmation,
        ),
      );
      final report = FullBackupRestoreReport.fromJson(_decodeResult(status));
      if (mounted) {
        setState(() {
          _restoreReport = report;
          _validation = null;
          _phase = 'completed';
          _phaseMessage = status.message;
        });
        widget.onRestored?.call();
      }
    } catch (error) {
      _showFailure(error, 'restore');
    } finally {
      if (mounted) setState(() => _isBusy = false);
    }
  }

  Future<FullBackupOperationStatusModel> _runOperation({
    required String expectedKind,
    required Future<int> Function() start,
  }) async {
    final operationId = await start();
    while (mounted) {
      final status = await widget.actions.getBackupOperationStatus(operationId);
      if (status.operationId != operationId || status.kind != expectedKind) {
        throw StateError('Backup status did not match the started operation.');
      }
      if (mounted) {
        setState(() {
          _phase = status.phase;
          _phaseMessage = status.message;
        });
      }
      switch (status.phase) {
        case 'completed':
          return status;
        case 'failed':
        case 'committed_needs_refresh':
          throw _BackupOperationFailure(status);
      }
      await Future<void>.delayed(const Duration(milliseconds: 120));
    }
    throw StateError(
        'Backup operation was interrupted because this view closed.');
  }

  Map<String, dynamic> _decodeResult(FullBackupOperationStatusModel status) {
    final result = status.resultJson;
    if (result == null) {
      throw StateError('The backup operation completed without a report.');
    }
    final decoded = jsonDecode(result);
    if (decoded is! Map<String, dynamic>) {
      throw const FormatException('Invalid backup operation report');
    }
    return decoded;
  }

  void _showFailure(Object error, String operationKind) {
    if (!mounted) return;
    final status = error is _BackupOperationFailure ? error.status : null;
    setState(() {
      _phase = status?.phase ?? 'failed';
      _phaseMessage = status?.message;
      _errorMessage = status?.errorMessage ?? error.toString();
      _failedOperationKind = status?.phase == 'committed_needs_refresh'
          ? 'committed_needs_refresh'
          : operationKind;
      if (status?.phase == 'committed_needs_refresh') {
        _committedNeedsRefresh = true;
        _validation = null;
        _restoreReport = null;
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final fileName = _selectedPath == null
        ? null
        : path_util.basename(_selectedPath!.replaceAll('\\', '/'));
    return Container(
      key: const ValueKey('full_backup_restore_panel'),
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
            'Restore from Full Backup',
            style: TextStyle(
                fontWeight: FontWeight.bold, fontSize: 13, color: Colors.white),
          ),
          const SizedBox(height: 4),
          const Text(
            'Choose a JSON backup to validate before import. Restore replaces backed-up conversations, memories, trust data, and tasks. Indexed documents and the vector cache are not included; source files remain untouched and may need re-indexing. Imported scheduled tasks stay disabled.',
            style: TextStyle(fontSize: 12, color: Color(0xFF8E8E93)),
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              OutlinedButton.icon(
                key: const ValueKey('choose_backup_file'),
                onPressed: (_isBusy ||
                        _isPickingFile ||
                        _isConfirmingRestore ||
                        _committedNeedsRefresh)
                    ? null
                    : _chooseBackup,
                icon: const Icon(Icons.folder_open_outlined, size: 16),
                label: Text(fileName == null
                    ? 'Choose Backup File'
                    : 'Choose Another File'),
              ),
              if (fileName != null)
                Text(fileName,
                    key: const ValueKey('selected_backup_file'),
                    style: const TextStyle(
                        color: Color(0xFFB7C7D9),
                        fontFamily: 'monospace',
                        fontSize: 11)),
              if (_validation != null)
                ElevatedButton.icon(
                  key: const ValueKey('restore_selected_backup'),
                  onPressed: (_isBusy || _isPickingFile || _isConfirmingRestore)
                      ? null
                      : _confirmRestore,
                  icon: const Icon(Icons.restore_rounded, size: 16),
                  label: const Text('Restore Backup'),
                ),
              if (_failedOperationKind == 'validate' && fileName != null)
                TextButton.icon(
                  key: const ValueKey('retry_backup_validation'),
                  onPressed: (_isBusy || _isPickingFile || _isConfirmingRestore)
                      ? null
                      : _validateSelected,
                  icon: const Icon(Icons.refresh, size: 16),
                  label: const Text('Retry Validation'),
                ),
              if (_failedOperationKind == 'restore' && _validation != null)
                TextButton.icon(
                  key: const ValueKey('retry_backup_restore'),
                  onPressed: (_isBusy || _isPickingFile || _isConfirmingRestore)
                      ? null
                      : _confirmRestore,
                  icon: const Icon(Icons.refresh, size: 16),
                  label: const Text('Retry Restore'),
                ),
            ],
          ),
          if (_isBusy) ...[
            const SizedBox(height: 12),
            const LinearProgressIndicator(
                minHeight: 2, color: Color(0xFF4A9EFF)),
            const SizedBox(height: 8),
            Text(_phaseMessage ?? 'Working with the selected backup…',
                key: const ValueKey('backup_operation_phase'),
                style: const TextStyle(
                    fontSize: 12,
                    fontFamily: 'monospace',
                    color: Color(0xFF4A9EFF))),
          ],
          if (_validation case final report?) ...[
            const SizedBox(height: 12),
            _buildReport(
              title: 'Validated ${report.sourceVersion} backup',
              lines: [
                '${report.sessionCount} sessions · ${report.messageCount} messages · ${report.summaryCount} summaries',
                '${report.explicitMemoryCount} memories · ${report.trustDomainCount} trust domains',
                '${report.scheduledTaskCount} tasks · ${report.scheduledTaskRunCount} task runs',
              ],
            ),
            if (report.sourceVersion == '0.5.0')
              const Padding(
                padding: EdgeInsets.only(top: 8),
                child: Text(
                  'This legacy backup will be migrated to the current format during restore.',
                  style: TextStyle(fontSize: 11, color: Color(0xFFF59E0B)),
                ),
              ),
          ],
          if (_phase == 'committed_needs_refresh') ...[
            const SizedBox(height: 12),
            const Text(
              'The database restore committed, but runtime refresh did not finish. Do not repeat the import; close and reopen the app before using memory or vector search.',
              key: ValueKey('restore_committed_refresh_warning'),
              style: TextStyle(color: Color(0xFFF59E0B), fontSize: 12),
            ),
          ] else if (_errorMessage case final error?) ...[
            const SizedBox(height: 12),
            Text(error,
                key: const ValueKey('backup_operation_error'),
                style: const TextStyle(color: Color(0xFFEF4444), fontSize: 12)),
          ],
          if (_restoreReport case final report?) ...[
            const SizedBox(height: 12),
            _buildReport(
              title: 'Restore completed',
              lines: [
                '${report.sessionCount} sessions · ${report.messageCount} messages restored',
                '${report.explicitMemoryCount} memories · ${report.trustDomainCount} trust domains restored',
                '${report.disabledTaskCount} imported tasks disabled for safety',
                report.migratedFromLegacy
                    ? 'Legacy ${report.sourceVersion} backup migrated'
                    : 'Backup format ${report.sourceVersion}',
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildReport({required String title, required List<String> lines}) =>
      Container(
        key: const ValueKey('backup_operation_report'),
        width: double.infinity,
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: const Color(0xFF101820),
          borderRadius: BorderRadius.circular(6),
          border: Border.all(color: const Color(0xFF334155)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(title,
                style: const TextStyle(
                    color: Color(0xFF4A9EFF), fontWeight: FontWeight.bold)),
            const SizedBox(height: 6),
            for (final line in lines)
              Padding(
                padding: const EdgeInsets.only(top: 2),
                child: Text(line,
                    style: const TextStyle(
                        color: Color(0xFFB7C7D9), fontSize: 11)),
              ),
          ],
        ),
      );
}

class _BackupOperationFailure implements Exception {
  final FullBackupOperationStatusModel status;
  const _BackupOperationFailure(this.status);
}

class _RestoreConfirmationDialog extends StatefulWidget {
  const _RestoreConfirmationDialog();

  @override
  State<_RestoreConfirmationDialog> createState() =>
      _RestoreConfirmationDialogState();
}

class _RestoreConfirmationDialogState
    extends State<_RestoreConfirmationDialog> {
  late final TextEditingController _controller;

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
        key: const ValueKey('restore_backup_confirmation_dialog'),
        backgroundColor: const Color(0xFF121212),
        title: const Text('Replace App Data?'),
        content: SizedBox(
          width: 460,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text(
                'This irreversibly replaces the backed-up conversations, explicit memories, trust data, and scheduled tasks. Imported tasks remain disabled. Indexed document data and the vector cache are cleared; source files and model files are not included or deleted.',
                style: TextStyle(fontSize: 13, color: Color(0xFF9E9E9E)),
              ),
              const SizedBox(height: 14),
              const Text('Type DELETE exactly to confirm:'),
              const SizedBox(height: 8),
              TextField(
                key: const ValueKey('restore_backup_confirmation_input'),
                controller: _controller,
                autofocus: true,
                style: const TextStyle(
                    color: Colors.white, fontFamily: 'monospace', fontSize: 13),
                decoration: const InputDecoration(hintText: 'DELETE'),
                onChanged: (_) => setState(() {}),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('cancel_restore_backup'),
            onPressed: () => Navigator.of(context).pop(),
            child: const Text('Cancel'),
          ),
          ElevatedButton(
            key: const ValueKey('confirm_restore_backup'),
            onPressed: _controller.text == 'DELETE'
                ? () => Navigator.of(context).pop(_controller.text)
                : null,
            child: const Text('Replace App Data'),
          ),
        ],
      );
}

String _requiredString(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! String || value.isEmpty) {
    throw FormatException('Backup report is missing $key');
  }
  return value;
}

int _requiredCount(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! num || value < 0) {
    throw FormatException('Backup report has an invalid $key');
  }
  return value.toInt();
}

bool _requiredBool(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! bool) {
    throw FormatException('Backup report has an invalid $key');
  }
  return value;
}
