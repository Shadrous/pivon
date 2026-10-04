#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <algorithm>
#include <string>
#include <vector>

#include "flutter_window.h"
#include "instance_coordinator.h"
#include "utils.h"

namespace {

struct ScopedHandle {
  HANDLE value{nullptr};
  ~ScopedHandle() {
    if (value != nullptr) CloseHandle(value);
  }
};

bool SummonExistingInstance(const std::wstring& profile_id) {
  return ForwardSummonToWindow(PIERTANOVA_WINDOW_CLASS_NAME,
                               PIERTANOVA_WINDOW_TITLE, profile_id, 5000);
}

std::wstring FlutterAssetDirectory() {
  std::vector<wchar_t> executable_path(1024);
  while (executable_path.size() <= 32768) {
    const DWORD copied = GetModuleFileNameW(
        nullptr, executable_path.data(),
        static_cast<DWORD>(executable_path.size()));
    if (copied == 0) {
      return {};
    }
    if (copied < executable_path.size()) {
      std::wstring directory(executable_path.data(), copied);
      const std::size_t separator = directory.find_last_of(L"\\/");
      if (separator == std::wstring::npos) {
        return {};
      }
      directory.resize(separator);
      directory += L"\\data";
      return directory;
    }
    executable_path.resize(executable_path.size() * 2);
  }
  return {};
}

}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  const InstanceMutex instance_mutex = AcquirePerUserInstanceMutex();
  if (instance_mutex.handle == nullptr) {
    const std::wstring message =
        L"Piertanova could not establish its per-user single-instance guard "
        L"(Windows error " + std::to_wstring(instance_mutex.error) + L").";
    MessageBoxW(nullptr, message.c_str(), L"Piertanova startup error",
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    return static_cast<int>(instance_mutex.error);
  }
  const ScopedHandle keep_instance_mutex{instance_mutex.handle};
  if (instance_mutex.already_exists) {
    if (SummonExistingInstance(instance_mutex.profile_id)) {
      return EXIT_SUCCESS;
    }
    MessageBoxW(nullptr,
                L"Piertanova is already running, but its window did not answer. "
                L"Open it from the tray or try again.",
                L"Piertanova is already running",
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    return static_cast<int>(ERROR_ALREADY_EXISTS);
  }

  // Attach to console when present (e.g., 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // Initialize COM, so that it is available for use in the library and/or
  // plugins.
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  const std::wstring asset_directory = FlutterAssetDirectory();
  if (asset_directory.empty()) {
    MessageBoxW(nullptr,
                L"Piertanova could not resolve its packaged Flutter assets.",
                L"Piertanova startup error",
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    return EXIT_FAILURE;
  }
  flutter::DartProject project(asset_directory);

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();
  const bool start_minimized =
      std::find(command_line_arguments.begin(), command_line_arguments.end(),
                "--minimized") != command_line_arguments.end();

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project, instance_mutex.profile_id, start_minimized);
  
  // Center initial Bar overlay cleanly on primary monitor
  int win_w = 660;
  int win_h = 82;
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
  if (!window.Create(PIERTANOVA_WINDOW_TITLE, origin, size)) {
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
