import 'package:flutter/material.dart';
import 'package:piertanova/data/services/window_service.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';
import 'piertanova_logo.dart';

/// Draggable custom title bar for desktop window overlay.
class WindowTitleBar extends StatelessWidget {
  final OverlayMode currentMode;
  final ValueChanged<OverlayMode> onModeChanged;
  final VoidCallback onOpenSettings;
  final VoidCallback? onClose;
  final bool isSleeping;
  final VoidCallback? onToggleSleep;

  const WindowTitleBar({
    super.key,
    required this.currentMode,
    required this.onModeChanged,
    required this.onOpenSettings,
    this.onClose,
    this.isSleeping = false,
    this.onToggleSleep,
  });

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final isCompact = constraints.maxWidth < 520;
        final isUltraCompact = constraints.maxWidth < 420;

        return Container(
          height: 36,
          padding: const EdgeInsets.symmetric(horizontal: 8),
          decoration: const BoxDecoration(
            color: AppColors.surface,
            border:
                Border(bottom: BorderSide(color: AppColors.divider, width: 1)),
          ),
          child: Row(
            children: [
              // 1. Draggable Logo + Title
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onPanStart: (_) => WindowService().startDrag(),
                onDoubleTap: () => WindowService().maximizeOrRestore(),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const PiertanovaLogo(size: 16),
                    const SizedBox(width: 6),
                    if (!isUltraCompact)
                      Text(
                        'PIERTANOVA',
                        style: AppTypography.caption.copyWith(
                          fontWeight: FontWeight.bold,
                          letterSpacing: 1.1,
                          fontSize: 11,
                          color: AppColors.textPrimary,
                        ),
                      ),
                    if (!isCompact) ...[
                      const SizedBox(width: 6),
                      Container(
                        padding: const EdgeInsets.symmetric(
                            horizontal: 4, vertical: 1),
                        decoration: BoxDecoration(
                          color: AppColors.primaryGlow,
                          borderRadius: BorderRadius.circular(3),
                        ),
                        child: Text('LOCAL',
                            style: AppTypography.monoSmall.copyWith(
                                fontSize: 8, color: AppColors.primary)),
                      ),
                    ],
                  ],
                ),
              ),

              // 2. Draggable Spacer (Left)
              Expanded(
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onPanStart: (_) => WindowService().startDrag(),
                  onDoubleTap: () => WindowService().maximizeOrRestore(),
                  child: const SizedBox(height: 36),
                ),
              ),

              // 3. Center Mode Switcher Tabs (Hidden in latched Working mode since the edge arrow handles expansion)
              if (currentMode == OverlayMode.docked)
                Container(
                  height: 24,
                  decoration: BoxDecoration(
                    color: AppColors.background,
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(color: AppColors.border),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      _ModeTab(
                        label: isCompact ? 'Work' : 'Work (Side)',
                        icon: Icons.chat_bubble_outline,
                        isSelected: currentMode == OverlayMode.working,
                        onTap: () => onModeChanged(OverlayMode.working),
                        compact: isCompact,
                      ),
                      _ModeTab(
                        label: isCompact ? 'Dock' : 'Dock (Full)',
                        icon: Icons.dock,
                        isSelected: currentMode == OverlayMode.docked,
                        onTap: () => onModeChanged(OverlayMode.docked),
                        compact: isCompact,
                      ),
                    ],
                  ),
                ),

              // 4. Draggable Spacer (Right)
              Expanded(
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onPanStart: (_) => WindowService().startDrag(),
                  onDoubleTap: () => WindowService().maximizeOrRestore(),
                  child: const SizedBox(height: 36),
                ),
              ),

              // 5. Actions (Direct interactive, instant clicks)
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (onToggleSleep != null) ...[
                    IconButton(
                      icon: Icon(
                        isSleeping ? Icons.bedtime_outlined : Icons.bolt,
                        size: 14,
                        color:
                            isSleeping ? AppColors.warning : AppColors.success,
                      ),
                      tooltip: isSleeping
                          ? 'Engine is Sleeping (0 MB VRAM) - Click to Wake'
                          : 'Engine is Active (<3.5 GB VRAM) - Click to Sleep (<10ms)',
                      onPressed: onToggleSleep,
                      padding: EdgeInsets.zero,
                      constraints:
                          const BoxConstraints(minWidth: 26, minHeight: 26),
                    ),
                    const SizedBox(width: 2),
                  ],
                  IconButton(
                    icon: const Icon(Icons.settings_outlined, size: 14),
                    tooltip: 'Settings',
                    onPressed: onOpenSettings,
                    padding: EdgeInsets.zero,
                    constraints:
                        const BoxConstraints(minWidth: 26, minHeight: 26),
                    color: AppColors.textMuted,
                  ),
                  const SizedBox(width: 2),
                  IconButton(
                    icon: const Icon(Icons.remove, size: 14),
                    tooltip: 'Minimize',
                    onPressed: () => WindowService().minimize(),
                    padding: EdgeInsets.zero,
                    constraints:
                        const BoxConstraints(minWidth: 26, minHeight: 26),
                    color: AppColors.textMuted,
                  ),
                  IconButton(
                    icon: const Icon(Icons.crop_square, size: 12),
                    tooltip: 'Maximize / Restore',
                    onPressed: () => WindowService().maximizeOrRestore(),
                    padding: EdgeInsets.zero,
                    constraints:
                        const BoxConstraints(minWidth: 26, minHeight: 26),
                    color: AppColors.textMuted,
                  ),
                  IconButton(
                    icon: const Icon(Icons.close, size: 14),
                    tooltip: 'Close to Tray',
                    onPressed: onClose ?? () => WindowService().close(),
                    padding: EdgeInsets.zero,
                    constraints:
                        const BoxConstraints(minWidth: 26, minHeight: 26),
                    color: AppColors.textMuted,
                  ),
                ],
              ),
            ],
          ),
        );
      },
    );
  }
}

class _ModeTab extends StatelessWidget {
  final String label;
  final IconData icon;
  final bool isSelected;
  final VoidCallback onTap;
  final bool compact;

  const _ModeTab({
    required this.label,
    required this.icon,
    required this.isSelected,
    required this.onTap,
    this.compact = false,
  });

  @override
  Widget build(BuildContext context) {
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(5),
      child: Container(
        padding: EdgeInsets.symmetric(horizontal: compact ? 6 : 8),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: isSelected ? AppColors.surfaceElevated : Colors.transparent,
          borderRadius: BorderRadius.circular(5),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              icon,
              size: 11,
              color: isSelected ? AppColors.primary : AppColors.textMuted,
            ),
            if (!compact || label.isNotEmpty) ...[
              const SizedBox(width: 3),
              Text(
                label,
                style: AppTypography.caption.copyWith(
                  fontSize: 9.5,
                  color:
                      isSelected ? AppColors.textPrimary : AppColors.textMuted,
                  fontWeight: isSelected ? FontWeight.w600 : FontWeight.normal,
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
