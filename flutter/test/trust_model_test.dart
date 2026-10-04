import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/trust_domain_model.dart';
import 'package:piertanova/ui/features/overlay/widgets/trust_badge.dart';

void main() {
  group('TrustDomainModel Tests', () {
    test('JSON serialization roundtrip', () {
      const model = TrustDomainModel(
        domain: 'doc.rust-lang.org',
        trustScore: 10.0,
        totalRatings: 50,
        tier: 'Authoritative',
        badgeColorHex: '#22C55E',
      );

      final json = model.toJson();
      final reconstructed = TrustDomainModel.fromJson(json);

      expect(reconstructed.domain, equals('doc.rust-lang.org'));
      expect(reconstructed.trustScore, equals(10.0));
      expect(reconstructed.tier, equals('Authoritative'));
      expect(reconstructed.totalRatings, equals(50));
      expect(reconstructed.legacyAggregateRatingCount, equals(50));
    });

    test('Default values on missing fields', () {
      final model = TrustDomainModel.fromJson({});
      expect(model.domain, equals(''));
      expect(model.trustScore, equals(5.0));
      expect(model.totalRatings, equals(0));
      expect(model.tier, equals('Unverified'));
    });
  });

  group('TrustBadge Widget Tests', () {
    testWidgets('Renders domain and score correctly', (tester) async {
      await tester.pumpWidget(
        const Directionality(
          textDirection: TextDirection.ltr,
          child: TrustBadge(
            domain: 'crates.io',
            trustScore: 9.3,
            tier: 'Authoritative',
          ),
        ),
      );

      expect(find.text('crates.io'), findsOneWidget);
      expect(find.text('Authoritative (9.3)'), findsOneWidget);
    });

    testWidgets('Renders compact mode', (tester) async {
      await tester.pumpWidget(
        const Directionality(
          textDirection: TextDirection.ltr,
          child: TrustBadge(
            domain: 'arxiv.org',
            trustScore: 9.6,
            compact: true,
          ),
        ),
      );

      expect(find.text('9.6/10'), findsOneWidget);
    });
  });
}
