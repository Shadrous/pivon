import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/repositories/scheduled_tasks_repository.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/features/scheduling/widgets/scheduled_task_history_card.dart';

/// View and control persisted Rust scheduled tasks and their run history.
class ScheduledTasksPanel extends StatefulWidget {
  final ScheduledTasksRepository repository;

  const ScheduledTasksPanel({
    super.key,
    required this.repository,
  });

  @override
  State<ScheduledTasksPanel> createState() => _ScheduledTasksPanelState();
}

class _ScheduledTasksPanelState extends State<ScheduledTasksPanel> {
  List<ScheduledTaskModel>? _tasks;
  String? _loadError;
  bool _loading = true;
  int _refreshGeneration = 0;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh() async {
    if (_loading && _refreshGeneration > 0) return;
    final generation = ++_refreshGeneration;
    setState(() {
      _loading = true;
      _loadError = null;
    });
    try {
      final tasks = await widget.repository.listTasks();
      if (mounted && generation == _refreshGeneration) {
        setState(() => _tasks = List.unmodifiable(tasks));
      }
    } catch (error) {
      if (mounted && generation == _refreshGeneration) {
        setState(
            () => _loadError = 'Could not refresh scheduled tasks: $error');
      }
    } finally {
      if (mounted && generation == _refreshGeneration) {
        setState(() => _loading = false);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final tasks = _tasks;
    return FocusTraversalGroup(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(18),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 920),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Container(
                      width: 40,
                      height: 40,
                      decoration: BoxDecoration(
                        color: AppColors.primaryGlow,
                        borderRadius: BorderRadius.circular(12),
                        border: Border.all(color: AppColors.borderHover),
                      ),
                      child: const Icon(Icons.schedule_outlined,
                          color: AppColors.primary),
                    ),
                    const SizedBox(width: 12),
                    const Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text('Scheduled tasks',
                              style: AppTypography.titleLarge),
                          SizedBox(height: 3),
                          Text(
                              'Review saved work, recent outcomes and follow-up needs.',
                              style: AppTypography.bodySmall),
                        ],
                      ),
                    ),
                    IconButton(
                      tooltip: _loading ? 'Refreshing tasks' : 'Refresh tasks',
                      onPressed: _loading ? null : _refresh,
                      icon: _loading
                          ? const SizedBox(
                              width: 16,
                              height: 16,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Icon(Icons.refresh),
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                if (_loadError != null) ...[
                  _notice(
                    icon: Icons.error_outline,
                    title: 'Task refresh failed',
                    message: tasks == null
                        ? _loadError!
                        : 'Showing the last saved task list. $_loadError',
                    color: AppColors.danger,
                    action: TextButton.icon(
                      onPressed: _loading ? null : _refresh,
                      icon: const Icon(Icons.refresh, size: 17),
                      label: const Text('Retry'),
                    ),
                  ),
                  const SizedBox(height: 10),
                ],
                if (_loading && tasks == null)
                  const _TaskLoadingCard()
                else if (tasks == null)
                  const SizedBox.shrink()
                else if (tasks.isEmpty)
                  _notice(
                    icon: Icons.event_available_outlined,
                    title: 'No scheduled tasks yet',
                    message:
                        'Tasks created in chat will appear here with their saved schedule and run outcomes.',
                    color: AppColors.textMuted,
                  )
                else
                  _taskList(tasks),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _taskList(List<ScheduledTaskModel> tasks) => Column(
        children: [
          for (final task in tasks)
            Padding(
              padding: const EdgeInsets.only(bottom: 9),
              child: ScheduledTaskHistoryCard(
                key: ValueKey('task:${task.id}'),
                task: task,
                repository: widget.repository,
                onRefreshTasks: _refresh,
              ),
            ),
        ],
      );

  Widget _notice({
    required IconData icon,
    required String title,
    required String message,
    required Color color,
    Widget? action,
  }) =>
      Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.07),
          borderRadius: BorderRadius.circular(12),
          border: Border.all(color: color.withValues(alpha: 0.26)),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(icon, color: color, size: 19),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title,
                      style: AppTypography.bodyRegular.copyWith(color: color)),
                  const SizedBox(height: 4),
                  Text(message, style: AppTypography.bodySmall),
                  if (action != null) ...[
                    const SizedBox(height: 4),
                    Align(alignment: Alignment.centerRight, child: action),
                  ],
                ],
              ),
            ),
          ],
        ),
      );
}

class _TaskLoadingCard extends StatelessWidget {
  const _TaskLoadingCard();

  @override
  Widget build(BuildContext context) => Container(
        padding: const EdgeInsets.symmetric(vertical: 22),
        decoration: BoxDecoration(
          color: AppColors.surface,
          borderRadius: BorderRadius.circular(12),
          border: Border.all(color: AppColors.border),
        ),
        child: const Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            SizedBox(
              width: 17,
              height: 17,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
            SizedBox(width: 10),
            Text('Loading saved tasks…', style: AppTypography.bodySmall),
          ],
        ),
      );
}
