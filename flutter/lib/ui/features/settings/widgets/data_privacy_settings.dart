import 'package:flutter/material.dart';
import '../../../../data/models/storage_stats_model.dart';
import '../../../../data/services/rust_bridge_service.dart';

/// Settings sub-panel for data management, privacy, full backups,
/// and 1-click debug log exports to Desktop.
class DataPrivacySettingsView extends StatefulWidget {
  const DataPrivacySettingsView({super.key});

  @override
  State<DataPrivacySettingsView> createState() =>
      _DataPrivacySettingsViewState();
}

class _DataPrivacySettingsViewState extends State<DataPrivacySettingsView> {
  final RustBridgeService _bridge = RustBridgeService();
  StorageStatsModel _stats = const StorageStatsModel();
  bool _isLoading = true;

  @override
  void initState() {
    super.initState();
    _loadStats();
  }

  Future<void> _loadStats() async {
    setState(() => _isLoading = true);
    try {
      final stats = await _bridge.getStorageStats();
      if (mounted) {
        setState(() {
          _stats = stats;
          _isLoading = false;
        });
      }
    } catch (_) {
      if (mounted) setState(() => _isLoading = false);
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
      final path = await _bridge.exportFullBackupJson();
      _showFeedback('Full database backup exported to: $path');
    } catch (e) {
      _showFeedback('Backup failed: $e', isSuccess: false);
    }
  }

  Future<void> _exportDebugLog() async {
    try {
      final path = await _bridge.exportDebugLogToDesktop();
      _showFeedback('Debug log (.md) with thoughts written to Desktop: $path');
    } catch (e) {
      _showFeedback('Debug log export failed: $e', isSuccess: false);
    }
  }

  Future<void> _showDeleteConfirmDialog() async {
    final controller = TextEditingController();
    bool canDelete = false;

    await showDialog(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (context, setDialogState) {
          return AlertDialog(
            backgroundColor: const Color(0xFF121212),
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(12),
              side: BorderSide(
                  color: const Color(0xFFEF4444).withValues(alpha: 0.4),
                  width: 1),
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
                    'This action is irreversible. All chat sessions, message trees, and consolidated memory summaries will be permanently deleted.',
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
                    controller: controller,
                    autofocus: true,
                    style: const TextStyle(
                        color: Colors.white,
                        fontFamily: 'monospace',
                        fontSize: 13),
                    decoration: InputDecoration(
                      hintText: 'DELETE',
                      hintStyle: const TextStyle(color: Color(0xFF555555)),
                      filled: true,
                      fillColor: const Color(0xFF1E1E1E),
                      contentPadding: const EdgeInsets.symmetric(
                          horizontal: 12, vertical: 10),
                      border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(6),
                        borderSide: const BorderSide(color: Color(0xFF333333)),
                      ),
                      focusedBorder: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(6),
                        borderSide: const BorderSide(color: Color(0xFFEF4444)),
                      ),
                    ),
                    onChanged: (val) {
                      setDialogState(() {
                        canDelete = val.trim() == 'DELETE';
                      });
                    },
                  ),
                ],
              ),
            ),
            actions: [
              TextButton(
                onPressed: () => Navigator.of(ctx).pop(),
                child: const Text('Cancel',
                    style: TextStyle(color: Color(0xFF9E9E9E))),
              ),
              ElevatedButton(
                onPressed: canDelete
                    ? () async {
                        Navigator.of(ctx).pop();
                        await _bridge.clearAllSessions();
                        await _loadStats();
                        _showFeedback(
                            'All conversation history wiped successfully.');
                      }
                    : null,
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
        },
      ),
    );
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

    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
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
                      _stats.formattedDatabaseSize,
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
              Wrap(
                spacing: 10,
                runSpacing: 10,
                children: [
                  _buildMetricChip('Sessions', '${_stats.sessionCount} active',
                      const Color(0xFF4A9EFF)),
                  _buildMetricChip('Messages', '${_stats.messageCount} stored',
                      const Color(0xFF818CF8)),
                  _buildMetricChip('Summaries', '${_stats.summaryCount} nodes',
                      const Color(0xFF34D399)),
                  _buildMetricChip('Chunks', '${_stats.chunkCount} indexed',
                      const Color(0xFFF59E0B)),
                  _buildMetricChip(
                      'Trust Graph',
                      '${_stats.trustDomainCount} domains',
                      const Color(0xFF22C55E)),
                  _buildMetricChip('Tasks', '${_stats.scheduledTaskCount} jobs',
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
                'Export all conversation sessions, message trees, source trust scores, and tasks into a portable JSON backup archive.',
                style: TextStyle(fontSize: 12, color: Color(0xFF8E8E93)),
              ),
              const SizedBox(height: 12),
              Row(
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
                  const SizedBox(width: 10),
                  OutlinedButton.icon(
                    onPressed: () => _bridge.openDataDirectory(),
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
              const Divider(color: Color(0xFF222222), height: 28),
              const Text(
                '1-Click Desktop Debug Log Exporter',
                style: TextStyle(
                    fontWeight: FontWeight.bold,
                    fontSize: 13,
                    color: Colors.white),
              ),
              const SizedBox(height: 4),
              const Text(
                'Generates a comprehensive Markdown (.md) log of the active session on your Desktop, capturing every reasoning thought stream, tool call arguments, and execution outputs for diagnostic inspection.',
                style: TextStyle(fontSize: 12, color: Color(0xFF8E8E93)),
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  ElevatedButton.icon(
                    onPressed: _exportDebugLog,
                    icon: const Icon(Icons.bug_report_outlined, size: 16),
                    label: const Text('Export Debug Log to Desktop (.md)'),
                    style: ElevatedButton.styleFrom(
                      backgroundColor: const Color(0xFF064E3B),
                      foregroundColor: const Color(0xFF34D399),
                      elevation: 0,
                      side: const BorderSide(color: Color(0xFF059669)),
                      shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(6)),
                    ),
                  ),
                  const SizedBox(width: 10),
                  OutlinedButton.icon(
                    onPressed: () => _bridge.openDesktopDirectory(),
                    icon: const Icon(Icons.desktop_windows_outlined, size: 16),
                    label: const Text('Open Desktop'),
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
                  final count = await _bridge.wipeVectorCache();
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
                  await _bridge.resetTrustScores();
                  await _loadStats();
                  _showFeedback(
                      'Source trust graph reset to curated defaults.');
                },
              ),
              const Divider(color: Color(0xFF222222), height: 24),
              _buildDangerRow(
                title: 'Wipe All Conversations',
                description:
                    'Permanently deletes all sessions, message history, and memory summaries.',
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
