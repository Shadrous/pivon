enum MemoryCandidateAttemptState {
  queued,
  candidatesCreated,
  noCandidates,
  skippedDisabled,
  skippedBusy,
  skippedStale,
  skippedUnavailable,
  failed,
}

/// A content-free outcome for detached conversation memory extraction.
class MemoryCandidateAttemptStatusModel {
  final String sourceSessionId;
  final String sourceMessageId;
  final MemoryCandidateAttemptState state;
  final int candidateCount;
  final int updatedAt;

  const MemoryCandidateAttemptStatusModel({
    required this.sourceSessionId,
    required this.sourceMessageId,
    required this.state,
    required this.candidateCount,
    required this.updatedAt,
  });

  factory MemoryCandidateAttemptStatusModel.fromJson(
      Map<String, dynamic> json) {
    final state = switch (json['state']) {
      'queued' => MemoryCandidateAttemptState.queued,
      'candidates_created' => MemoryCandidateAttemptState.candidatesCreated,
      'no_candidates' => MemoryCandidateAttemptState.noCandidates,
      'skipped_disabled' => MemoryCandidateAttemptState.skippedDisabled,
      'skipped_busy' => MemoryCandidateAttemptState.skippedBusy,
      'skipped_stale' => MemoryCandidateAttemptState.skippedStale,
      'skipped_unavailable' => MemoryCandidateAttemptState.skippedUnavailable,
      'failed' => MemoryCandidateAttemptState.failed,
      _ =>
        throw const FormatException('Unknown memory candidate attempt state.'),
    };
    final sessionId = json['source_session_id'];
    final messageId = json['source_message_id'];
    final count = json['candidate_count'];
    final updatedAt = json['updated_at'];
    if (sessionId is! String ||
        messageId is! String ||
        count is! int ||
        updatedAt is! int) {
      throw const FormatException('Invalid memory candidate attempt status.');
    }
    return MemoryCandidateAttemptStatusModel(
      sourceSessionId: sessionId,
      sourceMessageId: messageId,
      state: state,
      candidateCount: count,
      updatedAt: updatedAt,
    );
  }

  String get label => switch (state) {
        MemoryCandidateAttemptState.queued =>
          'Memory review is being prepared.',
        MemoryCandidateAttemptState.candidatesCreated =>
          '$candidateCount memory suggestion(s) need review.',
        MemoryCandidateAttemptState.noCandidates =>
          'No reviewable memory suggestions were found.',
        MemoryCandidateAttemptState.skippedDisabled =>
          'Conversation memory learning is off.',
        MemoryCandidateAttemptState.skippedBusy =>
          'Memory review was skipped while the assistant was busy.',
        MemoryCandidateAttemptState.skippedStale =>
          'Memory review was discarded because saved memories changed during extraction.',
        MemoryCandidateAttemptState.skippedUnavailable =>
          'Local memory review was unavailable.',
        MemoryCandidateAttemptState.failed =>
          'Memory suggestion extraction failed. No memory was confirmed.',
      };
}
