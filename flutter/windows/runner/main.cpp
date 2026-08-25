#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include "flutter_window.h"
#include "utils.h"

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  // Attach to console when present (e.g., 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // Initialize COM, so that it is available for use in the library and/or
  // plugins.
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  
  // Center initial Bar overlay cleanly on primary monitor
  int win_w = 680;
  int win_h = 100;
  int win_x = 100;
  int win_y = 100;
  HMONITOR primary_monitor = MonitorFromPoint({0, 0}, MONITOR_DEFAULTTOPRIMARY);
  MONITORINFO mon_info{};
  mon_info.cbSize = sizeof(MONITORINFO);
  if (GetMonitorInfo(primary_monitor, &mon_info)) {
    int screen_w = mon_info.rcWork.right - mon_info.rcWork.left;
    int screen_h = mon_info.rcWork.bottom - mon_info.rcWork.top;
    win_x = mon_info.rcWork.left + (screen_w - win_w) / 2;
    win_y = mon_info.rcWork.top + (screen_h - win_h) / 3;
  }
  Win32Window::Point origin(win_x, win_y);
  Win32Window::Size size(win_w, win_h);
  if (!window.Create(L"piertanova", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  ::CoUninitialize();
  return EXIT_SUCCESS;
}
