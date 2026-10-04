import 'dart:async';

import 'package:flutter/material.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/features/overlay/widgets/source_evidence_panel.dart';

/// User-owned domain preferences. This uses the same state as Sources cards.
class DomainPreferenceSettings extends StatefulWidget {
  final DomainPreferenceLoader? loadPreferences;
  final DomainPreferenceWriter? setPreference;
  final DomainPreferenceState? preferenceState;

  const DomainPreferenceSettings({
    super.key,
    this.loadPreferences,
    this.setPreference,
    this.preferenceState,
  });

  @override
  State<DomainPreferenceSettings> createState() =>
      _DomainPreferenceSettingsState();
}

class _DomainPreferenceSettingsState extends State<DomainPreferenceSettings> {
  final TextEditingController _domainController = TextEditingController();
  DomainPreferenceState get _state =>
      widget.preferenceState ?? DomainPreferenceState.shared;

  DomainPreferenceLoader get _load =>
      widget.loadPreferences ??
      () async => RustBridgeService().getDomainPreferences();
  DomainPreferenceWriter get _write =>
      widget.setPreference ??
      (domain, preference) =>
          RustBridgeService().setDomainPreference(domain, preference);

  @override
  void initState() {
    super.initState();
    _state.addListener(_onStateChanged);
    unawaited(_state.refresh(_load));
  }

  @override
  void didUpdateWidget(covariant DomainPreferenceSettings oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.preferenceState != widget.preferenceState) {
      (oldWidget.preferenceState ?? DomainPreferenceState.shared)
          .removeListener(_onStateChanged);
      _state.addListener(_onStateChanged);
      unawaited(_state.refresh(_load));
    }
  }

  void _onStateChanged() {
    if (mounted) setState(() {});
  }

  Future<void> _set(String rawDomain, int? preference,
      {bool clearInput = false}) async {
    final domain = rawDomain.trim().toLowerCase();
    if (domain.isEmpty) return;
    final saved = await _state.setPreference(
      domain: domain,
      preference: preference,
      write: _write,
      load: _load,
    );
    if (saved && mounted && clearInput) {
      _domainController.clear();
    }
  }

  @override
  void dispose() {
    _state.removeListener(_onStateChanged);
    _domainController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final domains = _state.preferences.keys.toList()..sort();
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: const Color(0xFF161B22),
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: const Color(0xFF30363D)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Your domain preferences',
              style: AppTypography.bodyRegular),
          const SizedBox(height: 4),
          const Text(
            'These replace one preference per domain and apply to every matching source card. They are separate from historical aggregate scores.',
            style: AppTypography.caption,
          ),
          const SizedBox(height: 10),
          Row(children: [
            Expanded(
              child: TextField(
                key: const ValueKey('domain-preference-input'),
                controller: _domainController,
                decoration: const InputDecoration(
                  labelText: 'Domain',
                  hintText: 'docs.example.com',
                  isDense: true,
                ),
                onChanged: (_) => setState(() {}),
              ),
            ),
            const SizedBox(width: 6),
            IconButton(
              key: const ValueKey('add-positive-domain-preference'),
              tooltip: 'Prefer domain',
              onPressed: _busy || _domainController.text.trim().isEmpty
                  ? null
                  : () => unawaited(
                      _set(_domainController.text, 1, clearInput: true)),
              icon: const Icon(Icons.thumb_up_alt_outlined),
              color: AppColors.success,
            ),
            IconButton(
              key: const ValueKey('add-negative-domain-preference'),
              tooltip: 'Disfavor domain',
              onPressed: _busy || _domainController.text.trim().isEmpty
                  ? null
                  : () => unawaited(
                      _set(_domainController.text, -1, clearInput: true)),
              icon: const Icon(Icons.thumb_down_alt_outlined),
              color: AppColors.danger,
            ),
          ]),
          if (_state.loading)
            const Padding(
              padding: EdgeInsets.only(top: 6),
              child: LinearProgressIndicator(minHeight: 2),
            ),
          if (_state.error != null)
            Row(children: [
              Expanded(
                child: Text(_state.error!,
                    style: AppTypography.caption.copyWith(
                      color: AppColors.danger,
                    )),
              ),
              TextButton(
                onPressed: _state.loading
                    ? null
                    : () => unawaited(_state.refresh(_load)),
                child: const Text('Retry'),
              ),
            ]),
          if (!_state.loading && _state.loaded && domains.isEmpty)
            const Padding(
              padding: EdgeInsets.only(top: 8),
              child: Text('No explicit domain preferences yet.',
                  style: AppTypography.caption),
            ),
          for (final domain in domains)
            ListTile(
              key: ValueKey('domain-preference-$domain'),
              dense: true,
              contentPadding: EdgeInsets.zero,
              title: Text(domain, style: AppTypography.bodyRegular),
              subtitle: Text(
                _state.preferences[domain] == 1
                    ? 'Your preference: positive'
                    : 'Your preference: negative',
                style: AppTypography.caption,
              ),
              trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                IconButton(
                  tooltip: 'Prefer $domain',
                  onPressed: _busy ? null : () => unawaited(_set(domain, 1)),
                  icon: Icon(Icons.thumb_up_alt_outlined,
                      color: _state.preferences[domain] == 1
                          ? AppColors.success
                          : AppColors.textMuted),
                ),
                IconButton(
                  tooltip: 'Disfavor $domain',
                  onPressed: _busy ? null : () => unawaited(_set(domain, -1)),
                  icon: Icon(Icons.thumb_down_alt_outlined,
                      color: _state.preferences[domain] == -1
                          ? AppColors.danger
                          : AppColors.textMuted),
                ),
                IconButton(
                  key: ValueKey('clear-domain-preference-$domain'),
                  tooltip: 'Clear $domain preference',
                  onPressed: _busy ? null : () => unawaited(_set(domain, null)),
                  icon: const Icon(Icons.clear),
                ),
              ]),
            ),
        ],
      ),
    );
  }

  bool get _busy => _state.loading || _state.pendingDomains.isNotEmpty;
}
