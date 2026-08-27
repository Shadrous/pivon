import 'package:flutter/material.dart';
import '../../../../data/models/trust_domain_model.dart';
import '../../overlay/widgets/trust_badge.dart';

/// Settings subpanel for managing the Search & Trust Graph engine.
class TrustGraphSettingsView extends StatefulWidget {
  const TrustGraphSettingsView({super.key});

  @override
  State<TrustGraphSettingsView> createState() => _TrustGraphSettingsViewState();
}

class _TrustGraphSettingsViewState extends State<TrustGraphSettingsView> {
  final TextEditingController _searchController = TextEditingController();
  final TextEditingController _addDomainController = TextEditingController();
  double _trustWeight = 0.35;
  String _searchFilter = '';

  // In-memory UI domain list (synced with Rust backend SQLite)
  final List<TrustDomainModel> _domains = [
    const TrustDomainModel(domain: 'doc.rust-lang.org', trustScore: 10.0, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'docs.rs', trustScore: 9.9, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'developer.mozilla.org', trustScore: 9.8, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'docs.flutter.dev', trustScore: 9.8, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'dart.dev', trustScore: 9.7, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'arxiv.org', trustScore: 9.6, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'en.wikipedia.org', trustScore: 9.2, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'github.com', trustScore: 9.1, totalRatings: 45, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'ietf.org', trustScore: 9.5, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'w3.org', trustScore: 9.5, totalRatings: 50, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'stackoverflow.com', trustScore: 8.8, totalRatings: 40, tier: 'Trusted', badgeColorHex: '#4A9EFF'),
    const TrustDomainModel(domain: 'arstechnica.com', trustScore: 8.5, totalRatings: 30, tier: 'Trusted', badgeColorHex: '#4A9EFF'),
    const TrustDomainModel(domain: 'news.ycombinator.com', trustScore: 8.5, totalRatings: 35, tier: 'Trusted', badgeColorHex: '#4A9EFF'),
    const TrustDomainModel(domain: 'crates.io', trustScore: 9.0, totalRatings: 40, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'pub.dev', trustScore: 9.0, totalRatings: 40, tier: 'Authoritative', badgeColorHex: '#22C55E'),
    const TrustDomainModel(domain: 'dev.to', trustScore: 7.0, totalRatings: 20, tier: 'Community', badgeColorHex: '#F59E0B'),
    const TrustDomainModel(domain: 'reddit.com', trustScore: 6.5, totalRatings: 30, tier: 'Community', badgeColorHex: '#F59E0B'),
    const TrustDomainModel(domain: 'medium.com', trustScore: 6.2, totalRatings: 25, tier: 'Community', badgeColorHex: '#F59E0B'),
    const TrustDomainModel(domain: 'x.com', trustScore: 5.0, totalRatings: 15, tier: 'Unverified', badgeColorHex: '#9CA3AF'),
  ];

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
          title: const Text('Add Trusted Domain', style: TextStyle(color: Colors.white)),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextField(
                controller: _addDomainController,
                style: const TextStyle(color: Colors.white),
                decoration: const InputDecoration(
                  labelText: 'Domain name (e.g. docs.flutter.dev)',
                  labelStyle: TextStyle(color: Colors.grey),
                  enabledBorder: UnderlineInputBorder(borderSide: BorderSide(color: Colors.grey)),
                  focusedBorder: UnderlineInputBorder(borderSide: BorderSide(color: Color(0xFF4A9EFF))),
                ),
              ),
              const SizedBox(height: 16),
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  const Text('Initial Trust Score:', style: TextStyle(color: Colors.white70)),
                  Text(newScore.toStringAsFixed(1), style: const TextStyle(color: Color(0xFF4A9EFF), fontWeight: FontWeight.bold)),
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
              style: ElevatedButton.styleFrom(backgroundColor: const Color(0xFF4A9EFF)),
              onPressed: () {
                final domain = _addDomainController.text.trim();
                if (domain.isNotEmpty) {
                  setState(() {
                    _domains.insert(
                      0,
                      TrustDomainModel(
                        domain: domain,
                        trustScore: newScore,
                        totalRatings: 10,
                        tier: newScore >= 9.0 ? 'Authoritative' : newScore >= 7.5 ? 'Trusted' : newScore >= 5.5 ? 'Community' : 'Unverified',
                        badgeColorHex: newScore >= 9.0 ? '#22C55E' : newScore >= 7.5 ? '#4A9EFF' : newScore >= 5.5 ? '#F59E0B' : '#9CA3AF',
                      ),
                    );
                  });
                  _addDomainController.clear();
                  Navigator.pop(ctx);
                }
              },
              child: const Text('Add Domain', style: TextStyle(color: Colors.black, fontWeight: FontWeight.bold)),
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final filtered = _domains.where((d) => d.domain.toLowerCase().contains(_searchFilter.toLowerCase())).toList();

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
                    style: TextStyle(color: Colors.white70, fontSize: 12, height: 1.4),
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
              const Text('Trust Ranking Weight (α)', style: TextStyle(color: Colors.white, fontWeight: FontWeight.bold, fontSize: 13)),
              Text('${(_trustWeight * 100).toInt()}% Trust / ${(100 - (_trustWeight * 100).toInt())}% Relevance', style: const TextStyle(color: Color(0xFF4A9EFF), fontSize: 12)),
            ],
          ),
          Slider(
            value: _trustWeight,
            min: 0.0,
            max: 1.0,
            divisions: 20,
            activeColor: const Color(0xFF4A9EFF),
            onChanged: (v) => setState(() => _trustWeight = v),
          ),
          const SizedBox(height: 16),

          // Domain Table Search & Actions
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _searchController,
                  onChanged: (v) => setState(() => _searchFilter = v),
                  style: const TextStyle(color: Colors.white, fontSize: 12),
                  decoration: InputDecoration(
                    hintText: 'Search domain reputations...',
                    hintStyle: const TextStyle(color: Colors.grey, fontSize: 12),
                    prefixIcon: const Icon(Icons.search, size: 16, color: Colors.grey),
                    isDense: true,
                    contentPadding: const EdgeInsets.symmetric(vertical: 8),
                    filled: true,
                    fillColor: const Color(0xFF1E1E1E),
                    border: OutlineInputBorder(borderRadius: BorderRadius.circular(6), borderSide: BorderSide.none),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              IconButton.filled(
                icon: const Icon(Icons.add, size: 18),
                style: IconButton.styleFrom(backgroundColor: const Color(0xFF4A9EFF), foregroundColor: Colors.black),
                tooltip: 'Add Custom Domain',
                onPressed: _showAddDomainDialog,
              ),
            ],
          ),
          const SizedBox(height: 12),

          // Domain List
          ListView.separated(
            shrinkWrap: true,
            physics: const NeverScrollableScrollPhysics(),
            itemCount: filtered.length,
            separatorBuilder: (_, __) => const Divider(color: Color(0xFF222222), height: 1),
            itemBuilder: (context, idx) {
              final d = filtered[idx];
              return Padding(
                padding: const EdgeInsets.symmetric(vertical: 8),
                child: Row(
                  children: [
                    Expanded(
                      flex: 4,
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(d.domain, style: const TextStyle(color: Colors.white, fontWeight: FontWeight.w600, fontSize: 13)),
                          const SizedBox(height: 2),
                          Text('${d.totalRatings} verified citations', style: const TextStyle(color: Colors.grey, fontSize: 10)),
                        ],
                      ),
                    ),
                    Expanded(
                      flex: 3,
                      child: TrustBadge.fromModel(d),
                    ),
                    IconButton(
                      icon: const Icon(Icons.delete_outline, size: 16, color: Colors.grey),
                      tooltip: 'Remove',
                      onPressed: () => setState(() => _domains.remove(d)),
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
