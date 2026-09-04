import 'package:flutter/material.dart';
import '../../../../data/models/config_model.dart';
import '../../../../data/models/trust_domain_model.dart';
import '../../overlay/widgets/trust_badge.dart';

import '../../../../data/services/rust_bridge_service.dart';

/// Settings subpanel for managing the Search & Trust Graph engine.
class TrustGraphSettingsView extends StatefulWidget {
  const TrustGraphSettingsView({super.key});

  @override
  State<TrustGraphSettingsView> createState() => _TrustGraphSettingsViewState();
}

class _TrustGraphSettingsViewState extends State<TrustGraphSettingsView> {
  final RustBridgeService _bridge = RustBridgeService();
  final TextEditingController _searchController = TextEditingController();
  final TextEditingController _addDomainController = TextEditingController();
  double _trustWeight = 0.35;
  PiertanovaConfig? _config;
  String _searchFilter = '';
  List<TrustDomainModel> _domains = [];
  bool _isLoading = true;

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
    final list = await _bridge.listTrustedDomains(search: _searchFilter);
    if (mounted) {
      setState(() {
        _domains = list;
        _isLoading = false;
      });
    }
  }

  @override
  void dispose() {
    _searchController.dispose();
    _addDomainController.dispose();
    super.dispose();
  }

  void _showAddDomainDialog() {
    double newScore = 8.0;
    showDialog(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (context, setDlgState) => AlertDialog(
          backgroundColor: const Color(0xFF1E1E1E),
          title: const Text('Add Trusted Domain',
              style: TextStyle(color: Colors.white)),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextField(
                controller: _addDomainController,
                style: const TextStyle(color: Colors.white),
                decoration: const InputDecoration(
                  labelText: 'Domain name (e.g. docs.flutter.dev)',
                  labelStyle: TextStyle(color: Colors.grey),
                  enabledBorder: UnderlineInputBorder(
                      borderSide: BorderSide(color: Colors.grey)),
                  focusedBorder: UnderlineInputBorder(
                      borderSide: BorderSide(color: Color(0xFF4A9EFF))),
                ),
              ),
              const SizedBox(height: 16),
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  const Text('Initial Trust Score:',
                      style: TextStyle(color: Colors.white70)),
                  Text(newScore.toStringAsFixed(1),
                      style: const TextStyle(
                          color: Color(0xFF4A9EFF),
                          fontWeight: FontWeight.bold)),
                ],
              ),
              Slider(
                value: newScore,
                min: 1.0,
                max: 10.0,
                divisions: 90,
                activeColor: const Color(0xFF4A9EFF),
                onChanged: (v) => setDlgState(() => newScore = v),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx),
              child: const Text('Cancel', style: TextStyle(color: Colors.grey)),
            ),
            ElevatedButton(
              style: ElevatedButton.styleFrom(
                  backgroundColor: const Color(0xFF4A9EFF)),
              onPressed: () async {
                final domain = _addDomainController.text.trim();
                if (domain.isNotEmpty) {
                  await _bridge.rateSourceTrust(domain, newScore);
                  _addDomainController.clear();
                  if (ctx.mounted) Navigator.pop(ctx);
                  _loadDomains();
                }
              },
              child: const Text('Add Domain',
                  style: TextStyle(
                      color: Colors.black, fontWeight: FontWeight.bold)),
            ),
          ],
        ),
      ),
    );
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
                    'Search & Trust Graph ranks multi-provider web findings using Bayesian authority scoring (1–10). Authoritative sources are prioritized during parallel search synthesis.',
                    style: TextStyle(
                        color: Colors.white70, fontSize: 12, height: 1.4),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 20),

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
              const SizedBox(width: 8),
              IconButton.filled(
                icon: const Icon(Icons.add, size: 18),
                style: IconButton.styleFrom(
                    backgroundColor: const Color(0xFF4A9EFF),
                    foregroundColor: Colors.black),
                tooltip: 'Add Custom Domain',
                onPressed: _showAddDomainDialog,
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
          else if (_domains.isEmpty)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 24),
              child: Center(
                child: Text(
                  'No domain reputations found.',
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
                            Text('${d.totalRatings} verified citations',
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
                        tooltip: 'Remove',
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
