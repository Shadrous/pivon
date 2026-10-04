import 'package:flutter/material.dart';
import '../../../../data/models/config_model.dart';
import '../../../../data/models/trust_domain_model.dart';
import '../../../../data/services/rust_bridge_service.dart';
import '../../overlay/widgets/trust_badge.dart';
import '../../overlay/widgets/source_evidence_panel.dart';
import 'domain_preference_settings.dart';

/// Settings subpanel for managing the Search & Trust Graph engine.
class TrustGraphSettingsView extends StatefulWidget {
  final DomainPreferenceLoader? preferenceLoader;
  final DomainPreferenceWriter? preferenceWriter;
  final DomainPreferenceState? preferenceState;

  const TrustGraphSettingsView({
    super.key,
    this.preferenceLoader,
    this.preferenceWriter,
    this.preferenceState,
  });

  @override
  State<TrustGraphSettingsView> createState() => _TrustGraphSettingsViewState();
}

class _TrustGraphSettingsViewState extends State<TrustGraphSettingsView> {
  final RustBridgeService _bridge = RustBridgeService();
  final TextEditingController _searchController = TextEditingController();
  double _trustWeight = 0.35;
  PiertanovaConfig? _config;
  String _searchFilter = '';
  List<TrustDomainModel> _domains = [];
  bool _isLoading = true;
  String? _domainLoadError;

  @override
  void initState() {
    super.initState();
    _loadConfig();
    _loadDomains();
  }

  void _loadConfig() {
    try {
      final config = _bridge.getConfig();
      if (mounted) {
        setState(() {
          _config = config;
          _trustWeight = config.trustWeight;
        });
      }
    } catch (_) {
      // The parent settings flow may still be initializing the native bridge.
    }
  }

  Future<void> _saveTrustWeight(double value) async {
    final config = _config;
    if (config == null) return;
    final updated = config.copyWith(trustWeight: value);
    await _bridge.saveConfig(updated);
    if (mounted) setState(() => _config = updated);
  }

  Future<void> _loadDomains() async {
    setState(() => _isLoading = true);
    try {
      final list = await _bridge.listTrustedDomains(search: _searchFilter);
      if (!mounted) return;
      setState(() {
        _domains = list;
        _isLoading = false;
        _domainLoadError = null;
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _isLoading = false;
        _domainLoadError = 'Could not load aggregate ranking records: $error';
      });
    }
  }

  @override
  void dispose() {
    _searchController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return SingleChildScrollView(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          // Header description card
          Container(
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(
              color: const Color(0xFF161B22),
              borderRadius: BorderRadius.circular(8),
              border: Border.all(color: const Color(0xFF30363D)),
            ),
            child: const Row(
              children: [
                Icon(Icons.hub_outlined, color: Color(0xFF4A9EFF), size: 28),
                SizedBox(width: 12),
                Expanded(
                  child: Text(
                    'Search ranking uses curated priors and historical aggregate scores. These scores do not verify a citation. Your explicit domain preferences are managed separately below.',
                    style: TextStyle(
                        color: Colors.white70, fontSize: 12, height: 1.4),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 20),

          DomainPreferenceSettings(
            loadPreferences: widget.preferenceLoader,
            setPreference: widget.preferenceWriter,
            preferenceState: widget.preferenceState,
          ),
          const SizedBox(height: 20),
          const Text('Curated and historical aggregate scores',
              style: TextStyle(
                  color: Colors.white,
                  fontWeight: FontWeight.bold,
                  fontSize: 13)),
          const SizedBox(height: 4),
          const Text(
            'These ranking records may include curated priors and legacy ratings whose origin was not recorded. They are not your current up/down preferences.',
            style: TextStyle(color: Colors.white70, fontSize: 11),
          ),
          const SizedBox(height: 12),

          // Ranking Bias Slider
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              const Text('Trust Ranking Weight (α)',
                  style: TextStyle(
                      color: Colors.white,
                      fontWeight: FontWeight.bold,
                      fontSize: 13)),
              Text(
                  '${(_trustWeight * 100).toInt()}% Trust / ${(100 - (_trustWeight * 100).toInt())}% Relevance',
                  style:
                      const TextStyle(color: Color(0xFF4A9EFF), fontSize: 12)),
            ],
          ),
          Slider(
            value: _trustWeight,
            min: 0.0,
            max: 1.0,
            divisions: 20,
            activeColor: const Color(0xFF4A9EFF),
            onChanged: (v) {
              setState(() => _trustWeight = v);
              _saveTrustWeight(v);
            },
          ),
          const SizedBox(height: 16),

          // Domain Table Search & Actions
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _searchController,
                  onChanged: (v) {
                    _searchFilter = v;
                    _loadDomains();
                  },
                  style: const TextStyle(color: Colors.white, fontSize: 12),
                  decoration: InputDecoration(
                    hintText: 'Search domain reputations...',
                    hintStyle:
                        const TextStyle(color: Colors.grey, fontSize: 12),
                    prefixIcon:
                        const Icon(Icons.search, size: 16, color: Colors.grey),
                    isDense: true,
                    contentPadding: const EdgeInsets.symmetric(vertical: 8),
                    filled: true,
                    fillColor: const Color(0xFF1E1E1E),
                    border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(6),
                        borderSide: BorderSide.none),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 12),

          // Domain List / Loading / Empty
          if (_isLoading)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 24),
              child: Center(
                child: SizedBox(
                  width: 24,
                  height: 24,
                  child: CircularProgressIndicator(
                      strokeWidth: 2, color: Color(0xFF4A9EFF)),
                ),
              ),
            )
          else if (_domainLoadError != null)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 16),
              child: Text(_domainLoadError!,
                  style: const TextStyle(color: Colors.orange, fontSize: 11)),
            )
          else if (_domains.isEmpty)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 24),
              child: Center(
                child: Text(
                  'No curated or historical aggregate records found.',
                  style: TextStyle(color: Colors.grey, fontSize: 12),
                ),
              ),
            )
          else
            ListView.separated(
              shrinkWrap: true,
              physics: const NeverScrollableScrollPhysics(),
              itemCount: _domains.length,
              separatorBuilder: (_, __) =>
                  const Divider(color: Color(0xFF222222), height: 1),
              itemBuilder: (context, idx) {
                final d = _domains[idx];
                return Padding(
                  padding: const EdgeInsets.symmetric(vertical: 8),
                  child: Row(
                    children: [
                      Expanded(
                        flex: 4,
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(d.domain,
                                style: const TextStyle(
                                    color: Colors.white,
                                    fontWeight: FontWeight.w600,
                                    fontSize: 13)),
                            const SizedBox(height: 2),
                            Text(
                                'Historical rating entries: ${d.totalRatings} · origin unknown',
                                style: const TextStyle(
                                    color: Colors.grey, fontSize: 10)),
                          ],
                        ),
                      ),
                      Expanded(
                        flex: 3,
                        child: TrustBadge.fromModel(d),
                      ),
                      IconButton(
                        icon: const Icon(Icons.delete_outline,
                            size: 16, color: Colors.grey),
                        tooltip: 'Remove aggregate ranking record',
                        onPressed: () async {
                          await _bridge.deleteTrustedDomain(d.domain);
                          _loadDomains();
                        },
                      ),
                    ],
                  ),
                );
              },
            ),
        ],
      ),
    );
  }
}
