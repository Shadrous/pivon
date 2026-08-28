import 'package:flutter/material.dart';
import '../../../../data/repositories/debug_repository.dart';

/// Dedicated diagnostics controls. Debug capture is off by default and is
/// persisted by the Rust settings layer when the native bridge is active.
class DebugSettingsView extends StatefulWidget {
  const DebugSettingsView({super.key});

  @override
  State<DebugSettingsView> createState() => _DebugSettingsViewState();
}

class _DebugSettingsViewState extends State<DebugSettingsView> {
  final DebugRepository _debug = DebugRepository();
  late bool _enabled;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _enabled = _debug.enabled;
  }

  Future<void> _setEnabled(bool enabled) async {
    setState(() => _enabled = enabled);
    await _debug.setEnabled(enabled);
  }

  Future<void> _export() async {
    setState(() => _busy = true);
    try {
      final path = await _debug.exportSessionLog();
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('Debug log exported to $path')),
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          title: const Text('Enable inference debug mode'),
          subtitle: const Text(
            'Capture Rust request, response, thought, tool, approval, and context traces for troubleshooting. Off by default.',
          ),
          value: _enabled,
          activeThumbColor: const Color(0xFF4A9EFF),
          onChanged: _setEnabled,
        ),
        const SizedBox(height: 16),
        const Text(
          'Diagnostic data is stored locally under data/logs and may contain conversation text or tool arguments. Turn this off after reproducing an issue.',
          style: TextStyle(color: Color(0xFF9E9E9E), fontSize: 12, height: 1.4),
        ),
        const SizedBox(height: 20),
        ElevatedButton.icon(
          onPressed: _busy ? null : _export,
          icon: _busy
              ? const SizedBox(
                  width: 14,
                  height: 14,
                  child: CircularProgressIndicator(strokeWidth: 2),
                )
              : const Icon(Icons.file_download_outlined),
          label: const Text('Export diagnostic session log'),
        ),
      ],
    );
  }
}
