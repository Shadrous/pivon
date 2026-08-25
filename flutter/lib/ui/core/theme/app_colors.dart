import 'package:flutter/material.dart';

/// Dark Tech design tokens for Piertanova desktop UI.
class AppColors {
  AppColors._();

  // Backgrounds & Surfaces
  static const Color background = Color(0xFF0A0A0A);
  static const Color surface = Color(0xFF121212);
  static const Color surfaceElevated = Color(0xFF181818);
  static const Color surfaceHover = Color(0xFF202020);

  // Borders & Dividers
  static const Color border = Color(0x22FFFFFF);
  static const Color borderHover = Color(0x444A9EFF);
  static const Color divider = Color(0x18FFFFFF);

  // Primary Accents
  static const Color primary = Color(0xFF4A9EFF);
  static const Color primaryGlow = Color(0x334A9EFF);
  static const Color primaryHover = Color(0xFF6BB5FF);

  // Status & Telemetry Accents
  static const Color success = Color(0xFF00E676);
  static const Color warning = Color(0xFFFFB300); // Thinking / Pondering
  static const Color danger = Color(0xFFFF5252);  // OOM / Destructive
  static const Color toolAccent = Color(0xFFB388FF); // MCP / Tools

  // Typography
  static const Color textPrimary = Color(0xFFFFFFFF);
  static const Color textSecondary = Color(0xFFE0E0E0);
  static const Color textMuted = Color(0xFF888888);
  static const Color textSubtle = Color(0xFF555555);

  // Acrylic Overlay Tint
  static const Color acrylicTint = Color(0xEE0A0A0A);
}
