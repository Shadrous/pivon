import 'dart:async';

import 'package:flutter/material.dart';
import 'package:piertanova/data/models/source_evidence_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

typedef DomainPreferenceLoader = Future<Map<String, int>> Function();
typedef DomainPreferenceWriter = Future<void> Function(
    String domain, int? preference);
typedef SourceLinkOpener = Future<void> Function(Uri uri);

/// Shared cache keeps matching domains in sync across every visible turn.
class DomainPreferenceState extends ChangeNotifier {
  DomainPreferenceState();

  static final shared = DomainPreferenceState();

  final Map<String, int> preferences = {};
  final Set<String> pendingDomains = {};
  bool loaded = false;
  bool loading = false;
  String? error;
  int _revision = 0;

  Future<void> refresh(DomainPreferenceLoader load) async {
    if (loading || pendingDomains.isNotEmpty) return;
    loading = true;
    error = null;
    final revision = _revision;
    notifyListeners();
    try {
      final latest = await load();
      if (revision == _revision) {
        preferences
          ..clear()
          ..addAll({
            for (final entry in latest.entries)
              entry.key.trim().toLowerCase(): entry.value,
          });
        loaded = true;
      }
    } catch (exception) {
      error = 'Could not load domain preferences: $exception';
    } finally {
      loading = false;
      notifyListeners();
    }
  }

  Future<bool> setPreference({
    required String domain,
    required int? preference,
    required DomainPreferenceWriter write,
    required DomainPreferenceLoader load,
  }) async {
    if (loading || pendingDomains.isNotEmpty) return false;
    pendingDomains.add(domain);
    error = null;
    notifyListeners();
    try {
      await write(domain, preference);
    } catch (exception) {
      error = 'Could not save domain preference: $exception';
      pendingDomains.remove(domain);
      notifyListeners();
      return false;
    }

    _revision++;
    if (preference == null) {
      preferences.remove(domain);
    } else {
      preferences[domain] = preference;
    }
    loaded = true;
    loading = true;
    notifyListeners();

    final revision = _revision;
    try {
      final latest = await load();
      if (revision == _revision) {
        preferences
          ..clear()
          ..addAll({
            for (final entry in latest.entries)
              entry.key.trim().toLowerCase(): entry.value,
          });
      }
      error = null;
    } catch (exception) {
      error = 'Saved preference, but could not reload it: $exception';
    } finally {
      loading = false;
      pendingDomains.remove(domain);
      notifyListeners();
    }
    return true;
  }
}

/// Collapsed, assistant-turn source evidence with explicit user-owned domain votes.
class SourceEvidencePanel extends StatefulWidget {
  final List<SourceEvidence> sources;
  final DomainPreferenceLoader? loadPreferences;
  final DomainPreferenceWriter? setPreference;
  final SourceLinkOpener? openLink;
  final DomainPreferenceState? preferenceState;

  const SourceEvidencePanel({
    super.key,
    required this.sources,
    this.loadPreferences,
    this.setPreference,
    this.openLink,
    this.preferenceState,
  });

  @override
  State<SourceEvidencePanel> createState() => _SourceEvidencePanelState();
}

class _SourceEvidencePanelState extends State<SourceEvidencePanel> {
  bool _expanded = false;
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
    _state.addListener(_onPreferenceStateChanged);
  }

  @override
  void didUpdateWidget(covariant SourceEvidencePanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.preferenceState != widget.preferenceState) {
      (oldWidget.preferenceState ?? DomainPreferenceState.shared)
          .removeListener(_onPreferenceStateChanged);
      _state.addListener(_onPreferenceStateChanged);
    }
    if (!_sameSources(oldWidget.sources, widget.sources) &&
        widget.sources.isNotEmpty &&
        _expanded) {
      unawaited(_refreshPreferences());
    }
  }

  bool _sameSources(List<SourceEvidence> left, List<SourceEvidence> right) =>
      left.length == right.length &&
      List.generate(left.length, (index) => index)
          .every((index) => left[index].sourceId == right[index].sourceId);

  void _onPreferenceStateChanged() {
    if (mounted) setState(() {});
  }

  Future<void> _refreshPreferences() => _state.refresh(_load);

  Future<void> _changePreference(String domain, int? preference) async {
    await _state.setPreference(
      domain: domain,
      preference: preference,
      write: _write,
      load: _load,
    );
  }

  int? _preference(SourceEvidence source) => _state.loaded
      ? _state.preferences[source.domain.toLowerCase()]
      : source.domainPreference;

  static Uri? safeSourceUri(SourceEvidence source) {
    final uri = Uri.tryParse(source.url);
    final domain = source.domain.trim().toLowerCase();
    if (uri == null ||
        (uri.scheme != 'https' && uri.scheme != 'http') ||
        uri.userInfo.isNotEmpty ||
        uri.host.isEmpty ||
        domain.isEmpty) {
      return null;
    }
    final host = uri.host.toLowerCase();
    if (host != domain && !host.endsWith('.$domain')) return null;
    return uri;
  }

  Future<void> _open(SourceEvidence source) async {
    final uri = safeSourceUri(source);
    if (uri == null) return;
    try {
      final opener = widget.openLink ??
          (uri) async => RustBridgeService().openSourceUrl(uri.toString());
      await opener(uri);
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('Could not open source link: $error')),
        );
      }
    }
  }

  @override
  void dispose() {
    _state.removeListener(_onPreferenceStateChanged);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (widget.sources.isEmpty) return const SizedBox.shrink();
    return Container(
      margin: const EdgeInsets.only(bottom: 8),
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(7),
        border: Border.all(color: AppColors.border.withValues(alpha: 0.7)),
        color: AppColors.surfaceElevated.withValues(alpha: 0.5),
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        InkWell(
          key: const ValueKey('sources-toggle'),
          onTap: () {
            setState(() => _expanded = !_expanded);
            if (_expanded) {
              unawaited(_refreshPreferences());
            }
          },
          borderRadius: BorderRadius.circular(7),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 6),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Icon(Icons.source_outlined, size: 14, color: AppColors.textMuted),
              const SizedBox(width: 5),
              Flexible(
                child: Text('Sources (${widget.sources.length})',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: AppTypography.monoSmall
                        .copyWith(color: AppColors.textMuted, fontSize: 10.5)),
              ),
              const SizedBox(width: 4),
              Icon(_expanded ? Icons.expand_less : Icons.expand_more,
                  size: 15, color: AppColors.textMuted),
            ]),
          ),
        ),
        if (_expanded)
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (_state.loading) const LinearProgressIndicator(minHeight: 2),
                for (final source in widget.sources) _buildCard(source),
                if (_state.error != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 6),
                    child: Row(children: [
                      Expanded(
                        child: Text(_state.error!,
                            style: AppTypography.caption
                                .copyWith(color: AppColors.danger)),
                      ),
                      TextButton(
                        onPressed: _state.loading
                            ? null
                            : () => unawaited(_refreshPreferences()),
                        child: const Text('Retry'),
                      ),
                    ]),
                  ),
                Padding(
                  padding: const EdgeInsets.only(top: 6),
                  child: Text(
                    'Votes apply to the whole domain and update every matching card.',
                    style: AppTypography.caption
                        .copyWith(color: AppColors.textMuted, fontSize: 10),
                  ),
                ),
              ],
            ),
          ),
      ]),
    );
  }

  Widget _buildCard(SourceEvidence source) {
    final domain = source.domain.trim().toLowerCase();
    final preference = _preference(source);
    final uri = safeSourceUri(source);
    final busy = _state.pendingDomains.isNotEmpty || _state.loading;
    final unavailable = _state.error != null && !_state.loaded;
    final preferenceLabel = unavailable
        ? 'Unavailable'
        : preference == 1
            ? 'Positive'
            : preference == -1
                ? 'Negative'
                : 'None';
    return Container(
      key: ValueKey('source-${source.sourceId}'),
      width: double.infinity,
      margin: const EdgeInsets.only(top: 7),
      padding: const EdgeInsets.all(9),
      decoration: BoxDecoration(
        color: AppColors.background.withValues(alpha: 0.7),
        borderRadius: BorderRadius.circular(6),
        border: Border.all(color: AppColors.border.withValues(alpha: 0.7)),
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        InkWell(
          onTap: uri == null ? null : () => unawaited(_open(source)),
          child: Text(
            source.title.isEmpty ? source.domain : source.title,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: AppTypography.bodyRegular.copyWith(
              color: uri == null ? AppColors.textPrimary : AppColors.primary,
              fontWeight: FontWeight.w600,
            ),
          ),
        ),
        const SizedBox(height: 3),
        Text(source.domain,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style:
                AppTypography.monoSmall.copyWith(color: AppColors.textMuted)),
        if (source.snippet.isNotEmpty) ...[
          const SizedBox(height: 5),
          Text(source.snippet,
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              style: AppTypography.caption.copyWith(height: 1.35)),
        ],
        const SizedBox(height: 5),
        Row(children: [
          Expanded(
            child: Text(
              busy ? 'Saving…' : 'Domain preference: $preferenceLabel',
              style: AppTypography.caption
                  .copyWith(fontSize: 10, color: AppColors.textMuted),
            ),
          ),
          IconButton(
            key: ValueKey('source-up-${source.sourceId}'),
            tooltip: 'Prefer ${source.domain}',
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
            padding: EdgeInsets.zero,
            onPressed:
                busy ? null : () => unawaited(_changePreference(domain, 1)),
            icon: Icon(Icons.thumb_up_alt_outlined,
                size: 15,
                color:
                    preference == 1 ? AppColors.success : AppColors.textMuted),
          ),
          IconButton(
            key: ValueKey('source-down-${source.sourceId}'),
            tooltip: 'Disfavor ${source.domain}',
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
            padding: EdgeInsets.zero,
            onPressed:
                busy ? null : () => unawaited(_changePreference(domain, -1)),
            icon: Icon(Icons.thumb_down_alt_outlined,
                size: 15,
                color:
                    preference == -1 ? AppColors.danger : AppColors.textMuted),
          ),
          IconButton(
            key: ValueKey('source-clear-${source.sourceId}'),
            tooltip: 'Clear ${source.domain} preference',
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
            padding: EdgeInsets.zero,
            onPressed: busy || preference == null
                ? null
                : () => unawaited(_changePreference(domain, null)),
            icon: const Icon(Icons.clear, size: 15),
          ),
        ]),
      ]),
    );
  }
}
