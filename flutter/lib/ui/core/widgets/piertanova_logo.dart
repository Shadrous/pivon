import 'dart:math' as math;
import 'package:flutter/material.dart';
import '../theme/app_colors.dart';

/// Bespoke vector logo for Piertanova featuring a geometric radiant nova core and particle orbit.
class PiertanovaLogo extends StatefulWidget {
  final double size;
  final bool isThinking;
  final Color? glowColor;

  const PiertanovaLogo({
    super.key,
    this.size = 28,
    this.isThinking = false,
    this.glowColor,
  });

  @override
  State<PiertanovaLogo> createState() => _PiertanovaLogoState();
}

class _PiertanovaLogoState extends State<PiertanovaLogo>
    with SingleTickerProviderStateMixin {
  late final AnimationController _controller;

  @override
  void initState() {
    super.initState();
    _controller = AnimationController(
      vsync: this,
      duration: const Duration(seconds: 3),
    );
    if (widget.isThinking) {
      _controller.repeat();
    }
  }

  @override
  void didUpdateWidget(covariant PiertanovaLogo oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.isThinking != oldWidget.isThinking) {
      if (widget.isThinking) {
        _controller.repeat();
      } else {
        _controller.stop();
        _controller.reset();
      }
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    // Keep animation ticks in the paint phase. Rebuilding the CustomPaint
    // subtree for every tick made the logo amplify unrelated parent rebuilds
    // during streaming and mode transitions.
    return RepaintBoundary(
      child: CustomPaint(
        size: Size(widget.size, widget.size),
        painter: _LogoPainter(
          rotation: _controller,
          isThinking: widget.isThinking,
          glowColor: widget.glowColor ?? AppColors.primary,
        ),
      ),
    );
  }
}

class _LogoPainter extends CustomPainter {
  final Animation<double> rotation;
  final bool isThinking;
  final Color glowColor;
  final Paint _glowPaint = Paint();
  final Paint _trackPaint = Paint()
    ..style = PaintingStyle.stroke
    ..strokeWidth = 1.2;
  final Paint _particlePaint = Paint()..style = PaintingStyle.fill;
  final Paint _corePaint = Paint();
  final Paint _dotPaint = Paint()
    ..color = Colors.white
    ..style = PaintingStyle.fill;
  Size? _shaderSize;
  Path? _corePath;
  double? _glowRadius;

  _LogoPainter({
    required this.rotation,
    required this.isThinking,
    required this.glowColor,
  }) : super(repaint: rotation);

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width / 2, size.height / 2);
    final radius = size.width / 2;

    // 1. Ambient Glow when thinking
    if (isThinking) {
      if (_glowRadius != radius) {
        _glowRadius = radius;
        _glowPaint.maskFilter = MaskFilter.blur(BlurStyle.normal, radius * 0.6);
      }
      _glowPaint.color = glowColor.withValues(alpha: 0.35);
      canvas.drawCircle(center, radius * 0.8, _glowPaint);
    }

    // 2. Orbital particle track (ellipse orbit)
    _trackPaint.color =
        isThinking ? glowColor.withValues(alpha: 0.6) : AppColors.border;

    canvas.save();
    canvas.translate(center.dx, center.dy);
    canvas.rotate(rotation.value * 2 * math.pi);

    final orbitRect = Rect.fromCenter(
      center: Offset.zero,
      width: radius * 1.8,
      height: radius * 1.0,
    );
    canvas.drawOval(orbitRect, _trackPaint);

    // Orbiting particle
    _particlePaint.color = glowColor;
    final particlePos = Offset(radius * 0.9, 0);
    canvas.drawCircle(particlePos, 2.5, _particlePaint);

    canvas.restore();

    // 3. Central Radiant Nova Diamond Core
    if (_shaderSize != size) {
      _shaderSize = size;
      _corePaint.shader = LinearGradient(
        colors: [
          glowColor,
          isThinking ? AppColors.warning : AppColors.primaryHover,
        ],
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
      ).createShader(Rect.fromCircle(center: center, radius: radius * 0.5));

      final r = radius * 0.55;
      _corePath = Path()
        ..moveTo(center.dx, center.dy - r)
        ..lineTo(center.dx + r * 0.6, center.dy)
        ..lineTo(center.dx, center.dy + r)
        ..lineTo(center.dx - r * 0.6, center.dy)
        ..close();
    }

    canvas.drawPath(_corePath!, _corePaint);

    // 4. Center jewel dot
    canvas.drawCircle(center, 1.8, _dotPaint);
  }

  @override
  bool shouldRepaint(covariant _LogoPainter oldDelegate) {
    return oldDelegate.isThinking != isThinking ||
        oldDelegate.glowColor != glowColor;
  }
}
