import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/stream_event.dart';

void main() {
  group('StreamEvent Deserialization Tests', () {
    test('Token delta deserialization', () {
      final json = {
        'type': 'Token',
        'payload': {'delta': 'hello world'},
      };

      final event = StreamEvent.fromJson(json);
      expect(event.type, StreamEventType.token);
      expect(event.delta, 'hello world');
    });

    test('ThoughtDelta deserialization', () {
      final json = {
        'type': 'ThoughtDelta',
        'payload': {'delta': 'Thinking about tools...'},
      };

      final event = StreamEvent.fromJson(json);
      expect(event.type, StreamEventType.thoughtDelta);
      expect(event.delta, 'Thinking about tools...');
    });

    test('ToolApprovalRequired deserialization', () {
      final json = {
        'type': 'ToolApprovalRequired',
        'payload': {
          'request_id': 'req_456',
          'tool_name': 'write_file',
          'arguments': {'path': 'main.rs', 'content': 'fn main() {}'},
        },
      };

      final event = StreamEvent.fromJson(json);
      expect(event.type, StreamEventType.toolApprovalRequired);
      expect(event.requestId, 'req_456');
      expect(event.toolName, 'write_file');
      expect(event.arguments?['path'], 'main.rs');
    });

    test('Completed and Cancelled events', () {
      final completed = StreamEvent.fromJson({
        'type': 'Completed',
        'payload': {'full_content': 'Done'},
      });
      expect(completed.type, StreamEventType.completed);
      expect(completed.fullContent, 'Done');

      final cancelled = StreamEvent.fromJson({'type': 'Cancelled'});
      expect(cancelled.type, StreamEventType.cancelled);
    });
  });
}
