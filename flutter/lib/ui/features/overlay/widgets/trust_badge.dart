import 'package:flutter/material.dart';
import '../../../../data/models/trust_domain_model.dart';

/// Clean pill badge displaying source domain trust score and tier.
class TrustBadge extends StatelessWidget {
  final String domain;
  final double trustScore;
  final String? tier;
  final Color? customColor;
  final bool compact;

  const TrustBadge({
    super.key,
    required this.domain,
    required this.trustScore,
    this.tier,
    this.customColor,
    this.compact = false,
  });

  factory TrustBadge.fromModel(TrustDomainModel model, {bool compact = false}) {
    return TrustBadge(
      domain: model.domain,
      trustScore: model.trustScore,
      tier: model.tier,
      customColor: model.badgeColor,
      compact: compact,
    );
  }

  Color _resolveColor() {
    if (customColor != null) return customColor!;
    if (trustScore >= 9.0) {
      return const Color(0xFF22C55E); // Authoritative green
    }
    if (trustScore >= 7.5) {
      return const Color(0xFF4A9EFF); // Trusted cyan
    }
    if (trustScore >= 5.5) {
      return const Color(0xFFF59E0B); // Community amber
    }
    if (trustScore >= 4.0) {
      return const Color(0xFF9CA3AF); // Unverified gray
    }
    return const Color(0xFFEF4444); // Low trust red
  }

  @override
  Widget build(BuildContext context) {
    final color = _resolveColor();
    final tierLabel = tier ??
        (trustScore >= 9.0
            ? 'Authoritative'
            : trustScore >= 7.5
                ? 'Trusted'
                : trustScore >= 5.5
                    ? 'Community'
                    : 'Unverified');

    if (compact) {
      return Container(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.15),
          borderRadius: BorderRadius.circular(4),
          border: Border.all(color: color.withValues(alpha: 0.4), width: 0.8),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.insights_outlined, size: 10, color: color),
            const SizedBox(width: 3),
            Text(
              '${trustScore.toStringAsFixed(1)}/10',
              style: TextStyle(
                color: color,
                fontSize: 10,
                fontWeight: FontWeight.bold,
                fontFamily: 'Consolas',
              ),
            ),
          ],
        ),
      );
    }

    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(6),
        border: Border.all(color: color.withValues(alpha: 0.35), width: 1.0),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.shield_outlined, size: 13, color: color),
          const SizedBox(width: 5),
          Text(
            domain,
            style: const TextStyle(
              color: Colors.white,
              fontSize: 11,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(width: 6),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 1),
            decoration: BoxDecoration(
              color: color.withValues(alpha: 0.2),
              borderRadius: BorderRadius.circular(3),
            ),
            child: Text(
              '$tierLabel (${trustScore.toStringAsFixed(1)})',
              style: TextStyle(
                color: color,
                fontSize: 10,
                fontWeight: FontWeight.bold,
              ),
            ),
          ),
        ],
      ),
    );
  }
}
