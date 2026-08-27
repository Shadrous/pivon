#include "flutter_window.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <optional>
#include <thread>

namespace {
static std::atomic<uint64_t> g_anim_counter{0};
}  // namespace

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <flutter_windows.h>

#include "flutter/generated_plugin_registrant.h"
#include "resource.h"

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  // Setup window control method channel
  window_channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      flutter_controller_->engine()->messenger(), "piertanova/window_control",
      &flutter::StandardMethodCodec::GetInstance());

  window_channel_->SetMethodCallHandler([this](const flutter::MethodCall<flutter::EncodableValue>& call,
                                               std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>> result) {
    HWND hwnd = GetHandle();
    if (!hwnd) {
      result->Error("NO_WINDOW", "Window handle is null");
      return;
    }

    if (call.method_name() == "startDrag") {
      ReleaseCapture();
      SendMessage(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
      result->Success();
    } else if (call.method_name() == "show") {
      RestoreAndShowWindow(hwnd);
      result->Success();
    } else if (call.method_name() == "hide") {
      ShowWindow(hwnd, SW_HIDE);
      result->Success();
    } else if (call.method_name() == "minimize") {
      ShowWindow(hwnd, SW_MINIMIZE);
      result->Success();
    } else if (call.method_name() == "maximize") {
      if (IsZoomed(hwnd)) {
        ShowWindow(hwnd, SW_RESTORE);
      } else {
        ShowWindow(hwnd, SW_MAXIMIZE);
      }
      result->Success();
    } else if (call.method_name() == "close") {
      if (flutter_controller_ && window_channel_ && !force_close_) {
        window_channel_->InvokeMethod("requestQuit", nullptr);
        result->Success();
      } else {
        force_close_ = true;
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        result->Success();
      }
    } else if (call.method_name() == "forceClose" || call.method_name() == "forceExit") {
      force_close_ = true;
      DestroyWindow(hwnd);
      PostQuitMessage(0);
      result->Success();
    } else if (call.method_name() == "isMaximized") {
      result->Success(flutter::EncodableValue(IsZoomed(hwnd) != 0));
    } else if (call.method_name() == "latchWindow") {
      std::string position = "right";
      int target_w_arg = 0;
      int target_h_arg = 0;

      if (call.arguments() && std::holds_alternative<flutter::EncodableMap>(*call.arguments())) {
        const auto& args = std::get<flutter::EncodableMap>(*call.arguments());
        auto pos_it = args.find(flutter::EncodableValue("position"));
        if (pos_it != args.end() && std::holds_alternative<std::string>(pos_it->second)) {
          position = std::get<std::string>(pos_it->second);
        }
        auto w_it = args.find(flutter::EncodableValue("width"));
        if (w_it != args.end() && std::holds_alternative<int>(w_it->second)) {
          target_w_arg = std::get<int>(w_it->second);
        }
        auto h_it = args.find(flutter::EncodableValue("height"));
        if (h_it != args.end() && std::holds_alternative<int>(h_it->second)) {
          target_h_arg = std::get<int>(h_it->second);
        }
      }

      HMONITOR monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
      if (monitor) {
        MONITORINFO info{};
        info.cbSize = sizeof(MONITORINFO);
        if (GetMonitorInfo(monitor, &info)) {
          UINT dpi = FlutterDesktopGetDpiForMonitor(monitor);
          double scale = (dpi > 0) ? (static_cast<double>(dpi) / 96.0) : 1.0;

          int screen_w = info.rcWork.right - info.rcWork.left;
          int screen_h = info.rcWork.bottom - info.rcWork.top;
          int target_x = info.rcWork.left;
          int target_y = info.rcWork.top;
          int target_w = 0;
          int target_h = 0;

          if (position == "right") {
            int log_w = target_w_arg > 0 ? target_w_arg : 440;
            int phys_w = (std::min)(static_cast<int>(log_w * scale), screen_w);
            int phys_h = screen_h;
            target_x = info.rcWork.right - phys_w;
            target_y = info.rcWork.top;
            target_w = phys_w;
            target_h = phys_h;
          } else if (position == "left") {
            int log_w = target_w_arg > 0 ? target_w_arg : 440;
            int phys_w = (std::min)(static_cast<int>(log_w * scale), screen_w);
            int phys_h = screen_h;
            target_x = info.rcWork.left;
            target_y = info.rcWork.top;
            target_w = phys_w;
            target_h = phys_h;
          } else if (position == "center") {
            int log_w = target_w_arg > 0 ? target_w_arg : 660;
            int log_h = target_h_arg > 0 ? target_h_arg : 82;
            int phys_w = (std::min)(static_cast<int>(log_w * scale), screen_w);
            int phys_h = (std::min)(static_cast<int>(log_h * scale), screen_h);
            target_x = info.rcWork.left + (screen_w - phys_w) / 2;
            target_y = info.rcWork.top + (screen_h - phys_h) / 3;
            target_w = phys_w;
            target_h = phys_h;
          } else if (position == "settings") {
            int log_w = target_w_arg > 0 ? target_w_arg : 740;
            int log_h = target_h_arg > 0 ? target_h_arg : 600;
            int phys_w = (std::min)(static_cast<int>(log_w * scale), screen_w);
            int phys_h = (std::min)(static_cast<int>(log_h * scale), screen_h);
            target_x = info.rcWork.left + (screen_w - phys_w) / 2;
            target_y = info.rcWork.top + (screen_h - phys_h) / 2;
            target_w = phys_w;
            target_h = phys_h;
          } else if (position == "docked") {
            int log_w = target_w_arg > 0 ? target_w_arg : 1240;
            int log_h = target_h_arg > 0 ? target_h_arg : 820;
            int phys_w = (std::min)(static_cast<int>(log_w * scale), screen_w);
            int phys_h = (std::min)(static_cast<int>(log_h * scale), screen_h);
            target_x = info.rcWork.left + (screen_w - phys_w) / 2;
            target_y = info.rcWork.top + (screen_h - phys_h) / 2;
            target_w = phys_w;
            target_h = phys_h;
          }

          RECT start_rect;
          GetWindowRect(hwnd, &start_rect);
          int start_x = start_rect.left;
          int start_y = start_rect.top;
          int start_w = start_rect.right - start_rect.left;
          int start_h = start_rect.bottom - start_rect.top;

          bool is_docked = (position == "docked");

          uint64_t anim_id = ++g_anim_counter;

          if (start_x == target_x && start_y == target_y && start_w == target_w && start_h == target_h) {
            SetWindowPos(hwnd, is_docked ? HWND_NOTOPMOST : HWND_TOPMOST,
                         target_x, target_y, target_w, target_h,
                         SWP_SHOWWINDOW | SWP_FRAMECHANGED);
          } else {
            // Asynchronous non-blocking smooth window glide (240ms ease-out cubic) with atomic cancellation
            std::thread([hwnd, is_docked, anim_id, start_x, start_y, start_w, start_h, target_x, target_y, target_w, target_h]() {
              const int duration_ms = 240;
              const int step_ms = 10;
              auto start_time = std::chrono::steady_clock::now();

              while (true) {
                if (anim_id != g_anim_counter.load()) {
                  return; // Superceded by newer window resize command
                }
                auto now = std::chrono::steady_clock::now();
                double elapsed = static_cast<double>(
                    std::chrono::duration_cast<std::chrono::milliseconds>(now - start_time).count());
                double progress = (std::min)(1.0, elapsed / duration_ms);
                // Smooth ease-out cubic interpolation
                double ease = 1.0 - std::pow(1.0 - progress, 3);

                int cur_x = static_cast<int>(start_x + (target_x - start_x) * ease);
                int cur_y = static_cast<int>(start_y + (target_y - start_y) * ease);
                int cur_w = static_cast<int>(start_w + (target_w - start_w) * ease);
                int cur_h = static_cast<int>(start_h + (target_h - start_h) * ease);

                SetWindowPos(hwnd, nullptr, cur_x, cur_y, cur_w, cur_h,
                             SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING);

                if (progress >= 1.0) break;
                std::this_thread::sleep_for(std::chrono::milliseconds(step_ms));
              }

              if (anim_id == g_anim_counter.load()) {
                SetWindowPos(hwnd, is_docked ? HWND_NOTOPMOST : HWND_TOPMOST,
                             target_x, target_y, target_w, target_h,
                             SWP_SHOWWINDOW | SWP_FRAMECHANGED | (is_docked ? 0 : SWP_NOACTIVATE));
              }
            }).detach();
          }
        }
      }
      result->Success();
    } else {
      result->NotImplemented();
    }
  });

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  // Initialize Windows System Tray icon
  InitializeSystemTray(GetHandle());

  return true;
}

void FlutterWindow::InitializeSystemTray(HWND hwnd) {
  if (tray_initialized_ || !hwnd) return;
  memset(&nid_, 0, sizeof(NOTIFYICONDATAW));
  nid_.cbSize = sizeof(NOTIFYICONDATAW);
  nid_.hWnd = hwnd;
  nid_.uID = 1;
  nid_.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
  nid_.uCallbackMessage = WM_TRAYICON;
  nid_.hIcon = LoadIcon(GetModuleHandle(nullptr), MAKEINTRESOURCE(IDI_APP_ICON));
  if (!nid_.hIcon) {
    nid_.hIcon = LoadIcon(nullptr, IDI_APPLICATION);
  }
  wcscpy_s(nid_.szTip, L"Piertanova — Local AI Assistant");
  Shell_NotifyIconW(NIM_ADD, &nid_);
  tray_initialized_ = true;
}

void FlutterWindow::RemoveSystemTray() {
  if (tray_initialized_) {
    Shell_NotifyIconW(NIM_DELETE, &nid_);
    tray_initialized_ = false;
  }
}

void FlutterWindow::RestoreAndShowWindow(HWND hwnd) {
  if (!hwnd) return;
  if (IsIconic(hwnd)) {
    ShowWindow(hwnd, SW_RESTORE);
  } else {
    ShowWindow(hwnd, SW_SHOW);
  }
  SetForegroundWindow(hwnd);
}

void FlutterWindow::ShowTrayContextMenu(HWND hwnd) {
  if (!hwnd) return;
  POINT pt;
  GetCursorPos(&pt);
  HMENU hMenu = CreatePopupMenu();
  if (hMenu) {
    AppendMenuW(hMenu, MF_STRING, ID_TRAY_SHOW, L"Show");
    AppendMenuW(hMenu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(hMenu, MF_STRING, ID_TRAY_QUIT, L"Quit");

    // Ensure the menu disappears when clicking outside
    SetForegroundWindow(hwnd);
    TrackPopupMenu(hMenu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, nullptr);
    PostMessage(hwnd, WM_NULL, 0, 0);
    DestroyMenu(hMenu);
  }
}

void FlutterWindow::OnDestroy() {
  RemoveSystemTray();

  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_FONTCHANGE:
      if (flutter_controller_) {
        flutter_controller_->engine()->ReloadSystemFonts();
      }
      break;

    case WM_TRAYICON: {
      switch (lparam) {
        case WM_LBUTTONUP:
        case WM_LBUTTONDBLCLK:
          RestoreAndShowWindow(hwnd);
          if (window_channel_) {
            window_channel_->InvokeMethod("trayShow", nullptr);
          }
          return 0;
        case WM_RBUTTONUP:
        case WM_CONTEXTMENU:
          ShowTrayContextMenu(hwnd);
          return 0;
      }
      break;
    }

    case WM_COMMAND: {
      int wmId = LOWORD(wparam);
      if (wmId == ID_TRAY_SHOW) {
        RestoreAndShowWindow(hwnd);
        if (window_channel_) {
          window_channel_->InvokeMethod("trayShow", nullptr);
        }
        return 0;
      } else if (wmId == ID_TRAY_QUIT) {
        if (flutter_controller_ && window_channel_ && !force_close_) {
          RestoreAndShowWindow(hwnd);
          window_channel_->InvokeMethod("requestQuit", nullptr);
        } else {
          force_close_ = true;
          DestroyWindow(hwnd);
          PostQuitMessage(0);
        }
        return 0;
      }
      break;
    }

    case WM_CLOSE: {
      // Re-entrancy guard
      if (!flutter_controller_ || !window_channel_ || force_close_) {
        force_close_ = true;
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        return 0;
      }
      // Intercept close (Alt+F4, Taskbar close, etc.) and prompt Flutter to inspect active agent tasks
      RestoreAndShowWindow(hwnd);
      window_channel_->InvokeMethod("requestQuit", nullptr);
      return 0; // Prevent immediate destruction before confirmation
    }
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
