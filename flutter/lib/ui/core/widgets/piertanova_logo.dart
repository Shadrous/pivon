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
  late AnimationController _controller;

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
    return AnimatedBuilder(
      animation: _controller,
      builder: (context, child) {
        return CustomPaint(
          size: Size(widget.size, widget.size),
          painter: _LogoPainter(
            rotation: _controller.value * 2 * math.pi,
            isThinking: widget.isThinking,
            glowColor: widget.glowColor ?? AppColors.primary,
          ),
        );
      },
    );
  }
}

class _LogoPainter extends CustomPainter {
  final double rotation;
  final bool isThinking;
  final Color glowColor;

  _LogoPainter({
    required this.rotation,
    required this.isThinking,
    required this.glowColor,
  });

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width / 2, size.height / 2);
    final radius = size.width / 2;

    // 1. Ambient Glow when thinking
    if (isThinking) {
      final glowPaint = Paint()
        ..color = glowColor.withValues(alpha: 0.35)
        ..maskFilter = MaskFilter.blur(BlurStyle.normal, radius * 0.6);
      canvas.drawCircle(center, radius * 0.8, glowPaint);
    }

    // 2. Orbital particle track (ellipse orbit)
    final trackPaint = Paint()
      ..color = isThinking ? glowColor.withValues(alpha: 0.6) : AppColors.border
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.2;

    canvas.save();
    canvas.translate(center.dx, center.dy);
    canvas.rotate(rotation);

    final orbitRect = Rect.fromCenter(
      center: Offset.zero,
      width: radius * 1.8,
      height: radius * 1.0,
    );
    canvas.drawOval(orbitRect, trackPaint);

    // Orbiting particle
    final particlePaint = Paint()
      ..color = glowColor
      ..style = PaintingStyle.fill;
    final particlePos = Offset(radius * 0.9, 0);
    canvas.drawCircle(particlePos, 2.5, particlePaint);

    canvas.restore();

    // 3. Central Radiant Nova Diamond Core
    final corePaint = Paint()
      ..shader = LinearGradient(
        colors: [
          glowColor,
          isThinking ? AppColors.warning : AppColors.primaryHover,
        ],
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
      ).createShader(Rect.fromCircle(center: center, radius: radius * 0.5));

    final path = Path();
    final r = radius * 0.55;
    path.moveTo(center.dx, center.dy - r); // Top
    path.lineTo(center.dx + r * 0.6, center.dy); // Right
    path.lineTo(center.dx, center.dy + r); // Bottom
    path.lineTo(center.dx - r * 0.6, center.dy); // Left
    path.close();

    canvas.drawPath(path, corePaint);

    // 4. Center jewel dot
    final dotPaint = Paint()
      ..color = Colors.white
      ..style = PaintingStyle.fill;
    canvas.drawCircle(center, 1.8, dotPaint);
  }

  @override
  bool shouldRepaint(covariant _LogoPainter oldDelegate) {
    return oldDelegate.rotation != rotation ||
        oldDelegate.isThinking != isThinking ||
        oldDelegate.glowColor != glowColor;
  }
}
