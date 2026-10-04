import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/scheduled_task_run_model.dart';
import 'package:piertanova/data/repositories/scheduled_tasks_repository.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

/// Task detail card with on-demand durable run history and task controls.
class ScheduledTaskHistoryCard extends StatefulWidget {
  final ScheduledTaskModel task;
  final ScheduledTasksRepository repository;
  final Future<void> Function() onRefreshTasks;

  const ScheduledTaskHistoryCard({
    super.key,
    required this.task,
    required this.repository,
    required this.onRefreshTasks,
  });

  @override
  State<ScheduledTaskHistoryCard> createState() =>
      _ScheduledTaskHistoryCardState();
}

class _ScheduledTaskHistoryCardState extends State<ScheduledTaskHistoryCard> {
  List<ScheduledTaskRunModel>? _runs;
  String? _historyError;
  String? _actionError;
  String? _actionMessage;
  String? _refreshError;
  String? _failedAction;
  bool _historyLoading = false;
  String? _pendingAction;
  bool _cancellationRequested = false;

  @override
  void didUpdateWidget(covariant ScheduledTaskHistoryCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    final latestTaskStatus = widget.task.lastStatus?.toLowerCase();
    if (widget.task.id != oldWidget.task.id ||
        latestTaskStatus == 'cancelled' ||
        latestTaskStatus == 'completed' ||
        latestTaskStatus == 'removed') {
      _cancellationRequested = false;
    }
  }

  Future<void> _loadHistory() async {
    if (!mounted || _historyLoading) return;
    setState(() {
      _historyLoading = true;
      _historyError = null;
    });
    try {
      final runs = await widget.repository.listRunHistory(widget.task.id);
      final newestFirst = List<ScheduledTaskRunModel>.of(runs)
        ..sort((a, b) {
          final occurrenceOrder = b.occurrenceAt.compareTo(a.occurrenceAt);
          if (occurrenceOrder != 0) return occurrenceOrder;
          final claimedOrder = b.claimedAt.compareTo(a.claimedAt);
          if (claimedOrder != 0) return claimedOrder;
          return b.attempt.compareTo(a.attempt);
        });
      if (mounted) setState(() => _runs = List.unmodifiable(newestFirst));
    } catch (error) {
      if (mounted) {
        setState(() => _historyError = 'Could not load run history: $error');
      }
    } finally {
      if (mounted) setState(() => _historyLoading = false);
    }
  }

  Future<void> _runAction(String action) async {
    if (!mounted || _pendingAction != null) return;
    setState(() {
      _pendingAction = action;
      _actionError = null;
      _actionMessage = null;
      _refreshError = null;
      _failedAction = null;
    });
    try {
      try {
        final task = widget.task;
        final accepted = action == 'cancel'
            ? await widget.repository.cancel(task.id)
            : await widget.repository.setEnabled(task.id, action == 'resume');
        if (!accepted) {
          throw StateError('Rust did not accept the task request');
        }
      } catch (error) {
        if (mounted) {
          setState(() {
            _failedAction = action;
            _actionError = 'Task action failed: $error';
          });
        }
        return;
      }

      if (!mounted) return;
      setState(() {
        if (action == 'cancel') _cancellationRequested = true;
        _actionMessage = action == 'cancel'
            ? 'Cancellation requested. The run history will show its final state.'
            : action == 'pause'
                ? 'Pause request saved.'
                : 'Resume request saved.';
      });
      await widget.onRefreshTasks();
      if (!mounted) return;
      if (_runs != null) await _loadHistory();
    } catch (error) {
      if (mounted) {
        setState(() => _refreshError =
            'The task request was accepted, but its view could not refresh: $error');
      }
    } finally {
      if (mounted) setState(() => _pendingAction = null);
    }
  }

  @override
  Widget build(BuildContext context) {
    final task = widget.task;
    final taskStatus = task.lastStatus?.toLowerCase();
    final attention = task.needsAttention ||
        task.lastRunStatus == 'needs-review' ||
        task.lastError != null ||
        taskStatus == 'needs-review' ||
        taskStatus?.startsWith('needs-attention') == true;
    final cancellationPending =
        _cancellationRequested || taskStatus == 'cancellation-requested';
    final accent = attention
        ? AppColors.warning
        : task.enabled
            ? AppColors.primary
            : AppColors.textMuted;
    const terminalStatuses = {'cancelled', 'completed', 'removed'};
    final isTerminal = terminalStatuses.contains(taskStatus) ||
        (!task.enabled &&
            task.maxRuns != null &&
            task.runCount >= task.maxRuns!);
    return Container(
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(
          color: attention
              ? AppColors.warning.withValues(alpha: 0.34)
              : AppColors.border,
        ),
      ),
      child: Theme(
        data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
        child: ExpansionTile(
          key: PageStorageKey('task-history:${task.id}'),
          onExpansionChanged: (expanded) {
            if (expanded && _runs == null && !_historyLoading) _loadHistory();
          },
          tilePadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 3),
          childrenPadding: const EdgeInsets.fromLTRB(14, 0, 14, 14),
          leading: Icon(
            attention ? Icons.warning_amber_rounded : Icons.schedule,
            color: accent,
          ),
          title: Text(
            task.description.isEmpty
                ? _taskTypeLabel(task.taskType)
                : task.description,
            style: AppTypography.titleMedium,
          ),
          subtitle: Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              '${_taskStateLabel(task, cancellationRequested: _cancellationRequested)} · ${task.scheduleType} · '
              '${task.runCount} ${task.runCount == 1 ? 'run' : 'runs'}',
              style: AppTypography.caption,
            ),
          ),
          children: [
            const Divider(color: AppColors.divider, height: 1),
            const SizedBox(height: 10),
            _taskDetails(task, accent, attention, cancellationPending),
            if (_actionMessage != null) ...[
              const SizedBox(height: 9),
              _inlineNotice(_actionMessage!, AppColors.primary,
                  storageKey: 'action-message'),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 9),
              _inlineNotice(_actionError!, AppColors.danger,
                  storageKey: 'action-error',
                  action: TextButton(
                    onPressed: _pendingAction == null && _failedAction != null
                        ? () => _runAction(_failedAction!)
                        : null,
                    child: const Text('Retry'),
                  )),
            ],
            if (_refreshError != null) ...[
              const SizedBox(height: 9),
              _inlineNotice(_refreshError!, AppColors.warning,
                  storageKey: 'refresh-error'),
            ],
            const SizedBox(height: 10),
            _historySection(),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                OutlinedButton.icon(
                  onPressed: _pendingAction != null ||
                          isTerminal ||
                          cancellationPending
                      ? null
                      : () => _runAction(task.enabled ? 'pause' : 'resume'),
                  icon: _pendingAction != null && _pendingAction != 'cancel'
                      ? const SizedBox(
                          width: 14,
                          height: 14,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : Icon(task.enabled ? Icons.pause : Icons.play_arrow,
                          size: 17),
                  label: Text(task.enabled ? 'Pause task' : 'Resume task'),
                ),
                OutlinedButton.icon(
                  onPressed: _pendingAction != null ||
                          !task.enabled ||
                          isTerminal ||
                          cancellationPending
                      ? null
                      : () => _runAction('cancel'),
                  icon: _pendingAction == 'cancel'
                      ? const SizedBox(
                          width: 14,
                          height: 14,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.cancel_outlined, size: 17),
                  label: const Text('Cancel task'),
                  style: OutlinedButton.styleFrom(
                    foregroundColor: AppColors.danger,
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _taskDetails(ScheduledTaskModel task, Color accent, bool attention,
          bool cancellationPending) =>
      Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _detail(
            'Task state',
            cancellationPending
                ? 'Cancellation requested'
                : task.lastStatus ?? (task.enabled ? 'enabled' : 'paused'),
          ),
          _detail('Schedule',
              '${task.scheduleType} · ${_scheduleExpression(task.scheduleExpr)}'),
          _detail('Next run', _formatTimestamp(task.nextRunAt)),
          _detail('Latest run', task.lastRunStatus ?? 'No run recorded'),
          _detail('Permission', task.permissionPolicy.replaceAll('_', ' ')),
          if (task.maxRuns != null)
            _detail('Run limit', '${task.runCount} of ${task.maxRuns}'),
          if (attention)
            Padding(
              padding: const EdgeInsets.only(top: 7),
              child: _inlineNotice(
                task.lastError ?? 'This task needs your attention.',
                AppColors.warning,
                storageKey: 'task-attention',
              ),
            ),
          if (!attention && task.lastResult != null)
            Padding(
              padding: const EdgeInsets.only(top: 7),
              child: _inlineNotice('Latest result: ${task.lastResult}', accent,
                  storageKey: 'task-latest-result'),
            ),
          if (task.lastTranscriptRef != null)
            _detail('Transcript reference', task.lastTranscriptRef!),
        ],
      );

  Widget _historySection() {
    if (_historyLoading && _runs == null) {
      return const Padding(
        padding: EdgeInsets.symmetric(vertical: 15),
        child: Center(
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              SizedBox(
                width: 16,
                height: 16,
                child: CircularProgressIndicator(strokeWidth: 2),
              ),
              SizedBox(width: 9),
              Text('Loading saved run history…',
                  style: AppTypography.bodySmall),
            ],
          ),
        ),
      );
    }
    if (_historyError != null) {
      final notice = _inlineNotice(
        _runs == null
            ? _historyError!
            : 'Showing the last saved history. $_historyError',
        AppColors.danger,
        storageKey: 'history-error',
        action: TextButton.icon(
          onPressed: _historyLoading ? null : _loadHistory,
          icon: const Icon(Icons.refresh, size: 16),
          label: const Text('Retry history'),
        ),
      );
      final previousRuns = _runs;
      if (previousRuns == null) return notice;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          notice,
          const SizedBox(height: 8),
          const Text('Previously loaded history',
              style: AppTypography.titleMedium),
          const SizedBox(height: 5),
          _historyLimitNotice(previousRuns),
          const SizedBox(height: 5),
          _historyList(previousRuns),
        ],
      );
    }
    final runs = _runs;
    if (runs == null) {
      return const Text('Expand to load saved run history.',
          style: AppTypography.caption);
    }
    if (runs.isEmpty) {
      return const _TaskHistoryEmpty();
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            const Expanded(
              child: Text('Run history', style: AppTypography.titleMedium),
            ),
            IconButton(
              tooltip:
                  _historyLoading ? 'Refreshing history' : 'Refresh history',
              onPressed: _historyLoading ? null : _loadHistory,
              icon: _historyLoading
                  ? const SizedBox(
                      width: 14,
                      height: 14,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : const Icon(Icons.refresh, size: 18),
            ),
          ],
        ),
        _historyLimitNotice(runs),
        const SizedBox(height: 5),
        _historyList(runs),
      ],
    );
  }

  Widget _historyLimitNotice(List<ScheduledTaskRunModel> runs) => Text(
        runs.length >= 100
            ? 'Showing the latest 100; older runs may be omitted.'
            : 'Latest task runs (up to 100).',
        style: AppTypography.caption,
      );

  Widget _historyList(List<ScheduledTaskRunModel> runs) => ConstrainedBox(
        constraints: const BoxConstraints(maxHeight: 260),
        child: Scrollbar(
          child: ListView.separated(
            key: PageStorageKey<String>(
                'task-history:${widget.task.id}:runs-list'),
            shrinkWrap: true,
            itemCount: runs.length,
            separatorBuilder: (_, __) => const Divider(
              color: AppColors.divider,
              height: 12,
            ),
            itemBuilder: (context, index) => _RunHistoryItem(run: runs[index]),
          ),
        ),
      );

  Widget _detail(String label, String value) => Padding(
        padding: const EdgeInsets.only(top: 5),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox(
              width: 104,
              child: Text(label, style: AppTypography.caption),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: SelectableText(
                value,
                key: PageStorageKey<String>(
                    'task-history:${widget.task.id}:detail:$label'),
                style: AppTypography.bodySmall,
              ),
            ),
          ],
        ),
      );

  Widget _inlineNotice(String message, Color color,
          {required String storageKey, Widget? action}) =>
      Container(
        width: double.infinity,
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.07),
          borderRadius: BorderRadius.circular(9),
          border: Border.all(color: color.withValues(alpha: 0.23)),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
                child: SelectableText(
              message,
              key: PageStorageKey<String>(
                  'task-history:${widget.task.id}:notice:$storageKey'),
              style: AppTypography.bodySmall,
            )),
            if (action != null) action,
          ],
        ),
      );
}

class _RunHistoryItem extends StatelessWidget {
  final ScheduledTaskRunModel run;

  const _RunHistoryItem({required this.run});

  @override
  Widget build(BuildContext context) {
    final needsAttention = run.needsAttention || run.status == 'failed';
    final color = needsAttention ? AppColors.warning : AppColors.textMuted;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(run.status.replaceAll('-', ' '),
                  style: AppTypography.bodyRegular.copyWith(color: color)),
              Text('Occurrence: ${_formatTimestamp(run.occurrenceAt)}',
                  style: AppTypography.caption),
              if (run.attempt > 1)
                Text('Attempt ${run.attempt}', style: AppTypography.caption),
              if (run.resultTruncated)
                const Text('Saved result shortened',
                    style: AppTypography.caption),
            ],
          ),
          if (run.startedAt != null)
            Text('Started ${_formatTimestamp(run.startedAt!)}',
                style: AppTypography.caption),
          if (run.finishedAt != null)
            Text('Finished ${_formatTimestamp(run.finishedAt!)}',
                style: AppTypography.caption),
          if (run.error != null) ...[
            const SizedBox(height: 4),
            _RunTextBlock(
                label: 'Needs attention',
                pageStorageId: 'task-run:${run.runId}:error',
                text: run.error!,
                color: AppColors.warning),
          ],
          if (run.result != null) ...[
            const SizedBox(height: 4),
            _RunTextBlock(
                label: 'Result',
                pageStorageId: 'task-run:${run.runId}:result',
                text: run.result!,
                color: AppColors.textSecondary),
          ],
          if (run.transcriptRef != null)
            Text('Transcript reference: ${run.transcriptRef}',
                style: AppTypography.monoSmall),
        ],
      ),
    );
  }
}

class _RunTextBlock extends StatelessWidget {
  final String label;
  final String pageStorageId;
  final String text;
  final Color color;

  const _RunTextBlock({
    required this.label,
    required this.pageStorageId,
    required this.text,
    required this.color,
  });

  @override
  Widget build(BuildContext context) => Container(
        width: double.infinity,
        padding: const EdgeInsets.all(9),
        decoration: BoxDecoration(
          color: AppColors.surfaceElevated,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: color.withValues(alpha: 0.2)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(label, style: AppTypography.caption.copyWith(color: color)),
            const SizedBox(height: 3),
            SelectableText(
              text,
              key: PageStorageKey<String>(pageStorageId),
              style: AppTypography.bodySmall,
            ),
          ],
        ),
      );
}

class _TaskHistoryEmpty extends StatelessWidget {
  const _TaskHistoryEmpty();

  @override
  Widget build(BuildContext context) => const Padding(
        padding: EdgeInsets.symmetric(vertical: 8),
        child: Row(
          children: [
            Icon(Icons.history, size: 17, color: AppColors.textMuted),
            SizedBox(width: 8),
            Text('This task has no recorded runs yet.',
                style: AppTypography.caption),
          ],
        ),
      );
}

String _taskTypeLabel(String taskType) => switch (taskType) {
      'agent_prompt' => 'Agent task',
      'system_command' => 'System task',
      'reminder' => 'Reminder',
      _ => taskType,
    };

String _taskStateLabel(ScheduledTaskModel task,
    {bool cancellationRequested = false}) {
  if (cancellationRequested) return 'Cancellation requested';
  final status = task.lastStatus?.toLowerCase();
  if (status == 'cancellation-requested') return 'Cancellation requested';
  if (status == 'cancelled' || status == 'removed') {
    return status == 'cancelled' ? 'Cancelled' : 'Removed';
  }
  if (status == 'needs-review' ||
      status?.startsWith('needs-attention') == true ||
      task.needsAttention ||
      task.lastError != null) {
    return 'Needs attention';
  }
  if (!task.enabled && task.maxRuns != null && task.runCount >= task.maxRuns!) {
    return 'Completed';
  }
  return task.enabled ? 'Enabled' : 'Paused';
}

String _scheduleExpression(String expression) {
  if (!expression.startsWith('TZ=')) return expression;
  final separator = expression.indexOf(';');
  if (separator < 0) return expression;
  final timezone = expression.substring(3, separator);
  final schedule = expression.substring(separator + 1);
  return '$schedule · $timezone';
}

String _formatTimestamp(int timestamp) {
  if (timestamp <= 0) return 'Not available';
  final date = DateTime.fromMillisecondsSinceEpoch(timestamp * 1000).toLocal();
  final hour = date.hour.toString().padLeft(2, '0');
  final minute = date.minute.toString().padLeft(2, '0');
  return '${date.year}-${date.month.toString().padLeft(2, '0')}-${date.day.toString().padLeft(2, '0')} '
      '$hour:$minute';
}
