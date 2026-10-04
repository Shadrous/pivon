import 'package:flutter/material.dart';

/// Dart model for a domain trust score record.
class TrustDomainModel {
  final String domain;
  final double trustScore;
  final int totalRatings;
  final String tier;
  final String badgeColorHex;

  const TrustDomainModel({
    required this.domain,
    required this.trustScore,
    required this.totalRatings,
    required this.tier,
    required this.badgeColorHex,
  });

  factory TrustDomainModel.fromJson(Map<String, dynamic> json) {
    return TrustDomainModel(
      domain: json['domain'] as String? ?? '',
      trustScore: (json['trust_score'] as num?)?.toDouble() ?? 5.0,
      totalRatings: (json['total_ratings'] as num?)?.toInt() ?? 0,
      tier: json['tier'] as String? ?? 'Unverified',
      badgeColorHex: json['badge_color'] as String? ?? '#9CA3AF',
    );
  }

  /// Historical aggregate count whose rating origins may not be recorded.
  int get legacyAggregateRatingCount => totalRatings;

  Map<String, dynamic> toJson() => {
        'domain': domain,
        'trust_score': trustScore,
        'total_ratings': totalRatings,
        'tier': tier,
        'badge_color': badgeColorHex,
      };

  Color get badgeColor {
    try {
      final hex = badgeColorHex.replaceAll('#', '');
      return Color(int.parse('FF$hex', radix: 16));
    } catch (_) {
      return const Color(0xFF9CA3AF);
    }
  }

  TrustDomainModel copyWith({
    String? domain,
    double? trustScore,
    int? totalRatings,
    String? tier,
    String? badgeColorHex,
  }) {
    return TrustDomainModel(
      domain: domain ?? this.domain,
      trustScore: trustScore ?? this.trustScore,
      totalRatings: totalRatings ?? this.totalRatings,
      tier: tier ?? this.tier,
      badgeColorHex: badgeColorHex ?? this.badgeColorHex,
    );
  }
}
