/// Human-facing labels for built-in tools with a safe fallback for MCP tools.
String friendlyToolName(String? id) {
  final known = <String, String>{
    'web_search': 'Web Search',
    'deep_search': 'Web Search',
    'search': 'Web Search',
    'read_file': 'Read File',
    'write_file': 'Write File',
    'shell_exec': 'Run Command',
    'ripgrep_search': 'Search Files',
    'rag_search': 'Search Memory',
    'index_folder': 'Index Files',
    'read_skills': 'Read Skill',
    'find_skills': 'Find Skills',
    'install_skill': 'Install Skill',
    'get_current_time': 'Check Time',
    'rate_source_trust': 'Rate Source',
    'memory': 'Manage Memory',
    'knowledge_search': 'Search Knowledge',
    'hardware_diagnostics': 'Hardware Status',
    'schedule_task': 'Schedule Task',
    'list_scheduled_tasks': 'View Schedules',
    'cancel_scheduled_task': 'Cancel Schedule',
    'set_scheduled_task_enabled': 'Update Schedule',
    'delete_scheduled_task': 'Delete Schedule',
  };
  if (id == null || id.trim().isEmpty) return 'Operation';
  final label = known[id.trim()];
  if (label != null) return label;
  final safeName = id
      .trim()
      .replaceAll(RegExp(r'[^A-Za-z0-9 _.-]'), '')
      .replaceAll(RegExp(r'[_-]+'), ' ')
      .replaceAll(RegExp(r'\s+'), ' ')
      .trim();
  if (safeName.isEmpty) return 'External Tool';
  return safeName
      .split(' ')
      .map((word) =>
          word.isEmpty ? word : '${word[0].toUpperCase()}${word.substring(1)}')
      .join(' ')
      .replaceAll('Mcp ', 'MCP ');
}

String toolStatusLabel(
    {required String? id, required bool running, bool? success}) {
  final name = friendlyToolName(id);
  if (running) return '$name · running';
  if (success == false) return '$name · failed';
  return name;
}
