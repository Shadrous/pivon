import 'dart:math' as math;
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';

/// Pure mathematical easing computation matching native CalculateGlideRect.
Rect calculateGlideRectPure(
    Rect startRect, Rect targetRect, double elapsedMs, double durationMs) {
  final double progress;
  if (durationMs > 0.0) {
    progress = (elapsedMs / durationMs).clamp(0.0, 1.0);
  } else {
    progress = 1.0;
  }
  // Ease-out cubic: 1 - (1 - t)^3
  final ease = 1.0 - math.pow(1.0 - progress, 3.0);

  final left = (startRect.left + (targetRect.left - startRect.left) * ease)
      .roundToDouble();
  final top =
      (startRect.top + (targetRect.top - startRect.top) * ease).roundToDouble();
  final right = (startRect.right + (targetRect.right - startRect.right) * ease)
      .roundToDouble();
  final bottom =
      (startRect.bottom + (targetRect.bottom - startRect.bottom) * ease)
          .roundToDouble();

  return Rect.fromLTRB(left, top, right, bottom);
}

void main() {
  group('Window Glide Interpolation Math Tests', () {
    const startRect = Rect.fromLTWH(100, 100, 660, 82);
    const targetRect = Rect.fromLTWH(200, 200, 560, 480);
    const durationMs = 200.0;

    test('t=0 returns exact start rect', () {
      final rect =
          calculateGlideRectPure(startRect, targetRect, 0.0, durationMs);
      expect(rect.left, startRect.left);
      expect(rect.top, startRect.top);
      expect(rect.right, startRect.right);
      expect(rect.bottom, startRect.bottom);
    });

    test('t=duration returns exact target rect', () {
      final rect =
          calculateGlideRectPure(startRect, targetRect, 200.0, durationMs);
      expect(rect.left, targetRect.left);
      expect(rect.top, targetRect.top);
      expect(rect.right, targetRect.right);
      expect(rect.bottom, targetRect.bottom);
    });

    test('t=0.5 matches ease-out cubic expected value (0.875 progression)', () {
      final rect =
          calculateGlideRectPure(startRect, targetRect, 100.0, durationMs);
      // ease-out cubic at t=0.5 is 1 - (0.5)^3 = 0.875
      const expectedLeft = 100.0 + (200.0 - 100.0) * 0.875;
      const expectedTop = 100.0 + (200.0 - 100.0) * 0.875;
      expect(rect.left, closeTo(expectedLeft, 1.0));
      expect(rect.top, closeTo(expectedTop, 1.0));
    });

    test('late tick (t > duration) is clamped to target rect', () {
      final rect =
          calculateGlideRectPure(startRect, targetRect, 350.0, durationMs);
      expect(rect.left, targetRect.left);
      expect(rect.top, targetRect.top);
      expect(rect.right, targetRect.right);
      expect(rect.bottom, targetRect.bottom);
    });

    test('negative elapsed time (t < 0) is clamped to start rect', () {
      final rect =
          calculateGlideRectPure(startRect, targetRect, -50.0, durationMs);
      expect(rect.left, startRect.left);
      expect(rect.top, startRect.top);
      expect(rect.right, startRect.right);
      expect(rect.bottom, startRect.bottom);
    });
  });
}
