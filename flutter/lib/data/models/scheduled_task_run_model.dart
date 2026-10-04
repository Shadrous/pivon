/// Durable history for one scheduled-task occurrence, owned by Rust storage.
class ScheduledTaskRunModel {
  final String runId;
  final String taskId;
  final int occurrenceAt;
  final int taskRevision;
  final String ownerId;
  final int attempt;
  final int claimedAt;
  final int? startedAt;
  final int? finishedAt;
  final String status;
  final String? result;
  final String? transcriptRef;
  final String? error;
  final bool resultTruncated;

  const ScheduledTaskRunModel({
    required this.runId,
    required this.taskId,
    required this.occurrenceAt,
    required this.taskRevision,
    required this.ownerId,
    required this.attempt,
    required this.claimedAt,
    required this.startedAt,
    required this.finishedAt,
    required this.status,
    required this.result,
    required this.transcriptRef,
    required this.error,
    required this.resultTruncated,
  });

  factory ScheduledTaskRunModel.fromJson(Map<String, dynamic> json) =>
      ScheduledTaskRunModel(
        runId: _runText(json, 'run_id'),
        taskId: _runText(json, 'task_id'),
        occurrenceAt: _runCount(json, 'occurrence_at'),
        taskRevision: _runCount(json, 'task_revision'),
        ownerId: _runText(json, 'owner_id'),
        attempt: _runCount(json, 'attempt'),
        claimedAt: _runCount(json, 'claimed_at'),
        startedAt: _optionalRunCount(json, 'started_at'),
        finishedAt: _optionalRunCount(json, 'finished_at'),
        status: _runText(json, 'status'),
        result: _optionalRunText(json, 'result'),
        transcriptRef: _optionalRunText(json, 'transcript_ref'),
        error: _optionalRunText(json, 'error'),
        resultTruncated: _requiredRunFlag(json, 'result_truncated'),
      );

  bool get needsAttention => status == 'needs-review' || error != null;
}

String _runText(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! String) throw FormatException('Invalid task run: $key');
  return value;
}

String? _optionalRunText(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value == null) return null;
  if (value is! String) throw FormatException('Invalid task run: $key');
  return value;
}

int _runCount(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! num || value < 0 || !value.isFinite || value != value.toInt()) {
    throw FormatException('Invalid task run: $key');
  }
  return value.toInt();
}

int? _optionalRunCount(Map<String, dynamic> json, String key) {
  if (json[key] == null) return null;
  return _runCount(json, key);
}

bool _requiredRunFlag(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! bool) throw FormatException('Invalid task run: $key');
  return value;
}
