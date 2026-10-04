#include "flutter_window.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <optional>
#include <string>

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <flutter_windows.h>

#include "flutter/generated_plugin_registrant.h"
#include "instance_coordinator.h"
#include "resource.h"

RECT CalculateGlideRect(const RECT& start_rect, const RECT& target_rect, double elapsed_ms, double duration_ms) {
  double progress = 0.0;
  if (duration_ms > 0.0) {
    progress = (std::max)(0.0, (std::min)(1.0, elapsed_ms / duration_ms));
  } else {
    progress = 1.0;
  }
  // Ease-out cubic curve
  double ease = 1.0 - std::pow(1.0 - progress, 3.0);

  RECT cur{};
  cur.left = static_cast<LONG>(std::round(start_rect.left + (target_rect.left - start_rect.left) * ease));
  cur.top = static_cast<LONG>(std::round(start_rect.top + (target_rect.top - start_rect.top) * ease));
  cur.right = static_cast<LONG>(std::round(start_rect.right + (target_rect.right - start_rect.right) * ease));
  cur.bottom = static_cast<LONG>(std::round(start_rect.bottom + (target_rect.bottom - start_rect.bottom) * ease));
  return cur;
}

FlutterWindow::FlutterWindow(const flutter::DartProject& project,
                             std::wstring profile_id, bool start_minimized)
    : project_(project),
      profile_id_(std::move(profile_id)),
      start_minimized_(start_minimized) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::ShouldBypassWindowAnimation(HWND hwnd) {
  if (!hwnd || !IsWindowVisible(hwnd)) {
    return true;
  }

  // 1. Remote Desktop / RDP Session
  if (GetSystemMetrics(SM_REMOTESESSION) != 0) {
    return true;
  }

  // 2. OS "Turn off all unnecessary animations" / Reduce Motion Accessibility
  BOOL anim_enabled = TRUE;
  if (SystemParametersInfo(SPI_GETCLIENTAREAANIMATION, 0, &anim_enabled, 0) && !anim_enabled) {
    return true;
  }

  // 3. Windows Battery Saver & Low Battery Throttling
  SYSTEM_POWER_STATUS pwr{};
  if (GetSystemPowerStatus(&pwr)) {
    // Battery Saver is actively enabled
    if (pwr.SystemStatusFlag == 1) {
      return true;
    }
    // Battery is critical (0x04) or low (0x02) and discharging
    if ((pwr.ACLineStatus == 0) && ((pwr.BatteryFlag & 0x04) || (pwr.BatteryFlag & 0x02))) {
      return true;
    }
  }

  return false;
}

void FlutterWindow::SnapWindowGeometry(HWND hwnd, const RECT& target_rect, bool is_docked) {
  if (!hwnd) return;
  int target_w = target_rect.right - target_rect.left;
  int target_h = target_rect.bottom - target_rect.top;
  SetWindowPos(hwnd, is_docked ? HWND_NOTOPMOST : HWND_TOPMOST,
               target_rect.left, target_rect.top, target_w, target_h,
               SWP_SHOWWINDOW | SWP_FRAMECHANGED | (is_docked ? 0 : SWP_NOACTIVATE));
}

void FlutterWindow::CancelGlide(const char* reason) {
  HWND hwnd = GetHandle();
  if (hwnd) {
    KillTimer(hwnd, TIMER_ID_GLIDE);
  }
  if (pending_latch_result_) {
    pending_latch_result_->Error("SUPERSEDED", reason ? reason : "Window glide was superseded");
    pending_latch_result_ = nullptr;
  }
}

void FlutterWindow::ProcessGlideTick(HWND hwnd) {
  if (!hwnd) return;
  LARGE_INTEGER qpc_now;
  QueryPerformanceCounter(&qpc_now);

  double elapsed_ms = 0.0;
  if (qpc_freq_.QuadPart > 0) {
    elapsed_ms = static_cast<double>(qpc_now.QuadPart - qpc_start_.QuadPart) * 1000.0 /
                 static_cast<double>(qpc_freq_.QuadPart);
  }

  double progress = (GLIDE_DURATION_MS > 0.0) ? (elapsed_ms / GLIDE_DURATION_MS) : 1.0;

  if (progress >= 1.0) {
    KillTimer(hwnd, TIMER_ID_GLIDE);

    // Revalidate target_rect against monitor DPI in case topology changed mid-glide
    HMONITOR monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if (monitor) {
      MONITORINFO info{};
      info.cbSize = sizeof(MONITORINFO);
      if (GetMonitorInfo(monitor, &info)) {
        if (glide_is_docked_) {
          int phys_w = (std::min)(glide_target_rect_.right - glide_target_rect_.left,
                                  static_cast<LONG>(info.rcWork.right - info.rcWork.left));
          int phys_h = (std::min)(glide_target_rect_.bottom - glide_target_rect_.top,
                                  static_cast<LONG>(info.rcWork.bottom - info.rcWork.top));
          glide_target_rect_.left = info.rcWork.left + (info.rcWork.right - info.rcWork.left - phys_w) / 2;
          glide_target_rect_.top = info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - phys_h) / 2;
          glide_target_rect_.right = glide_target_rect_.left + phys_w;
          glide_target_rect_.bottom = glide_target_rect_.top + phys_h;
        }
      }
    }

    SnapWindowGeometry(hwnd, glide_target_rect_, glide_is_docked_);
    if (pending_latch_result_) {
      pending_latch_result_->Success();
      pending_latch_result_ = nullptr;
    }
  } else {
    RECT cur = CalculateGlideRect(glide_start_rect_, glide_target_rect_, elapsed_ms, GLIDE_DURATION_MS);
    SetWindowPos(hwnd, nullptr, cur.left, cur.top, cur.right - cur.left, cur.bottom - cur.top,
                 SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING);
  }
}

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
      CancelGlide("USER_DRAG");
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
    } else if (call.method_name() == "registerGlobalHotkey") {
      if (!call.arguments() ||
          !std::holds_alternative<flutter::EncodableMap>(*call.arguments())) {
        result->Error("INVALID_HOTKEY", "Hotkey modifiers and virtual key are required.");
        return;
      }

      const auto& arguments = std::get<flutter::EncodableMap>(*call.arguments());
      const auto modifiers_it = arguments.find(flutter::EncodableValue("modifiers"));
      const auto virtual_key_it = arguments.find(flutter::EncodableValue("virtualKey"));
      if (modifiers_it == arguments.end() || virtual_key_it == arguments.end() ||
          !std::holds_alternative<int>(modifiers_it->second) ||
          !std::holds_alternative<int>(virtual_key_it->second)) {
        result->Error("INVALID_HOTKEY", "Hotkey modifiers and virtual key must be integers.");
        return;
      }

      const UINT modifiers = static_cast<UINT>(std::get<int>(modifiers_it->second));
      const UINT virtual_key = static_cast<UINT>(std::get<int>(virtual_key_it->second));
      constexpr UINT kSupportedModifiers = MOD_ALT | MOD_CONTROL | MOD_SHIFT;
      const bool valid_character =
          (virtual_key >= 0x30 && virtual_key <= 0x39) ||
          (virtual_key >= 0x41 && virtual_key <= 0x5A);
      const bool valid_function_key = virtual_key >= VK_F1 && virtual_key <= VK_F11;
      if (modifiers == 0 || (modifiers & ~kSupportedModifiers) != 0 ||
          (!valid_character && virtual_key != VK_SPACE && !valid_function_key)) {
        result->Error("INVALID_HOTKEY", "The shortcut uses an unsupported modifier or key.");
        return;
      }

      // Repeating the current binding is idempotent. For a change, register
      // the candidate before releasing the existing hot key so a conflict
      // leaves the previous binding working.
      if (active_global_hotkey_id_ != 0 &&
          modifiers == active_global_hotkey_modifiers_ &&
          virtual_key == active_global_hotkey_vk_) {
        result->Success();
        return;
      }

      // A previous rollback failure can leave more than one registration.
      // Clear all known registrations before retrying, or report uncertainty.
      if (registered_global_hotkey_ids_.size() > 1 ||
          (active_global_hotkey_id_ == 0 &&
           !registered_global_hotkey_ids_.empty())) {
        std::string cleanup_error;
        if (!UnregisterGlobalHotkeys(&cleanup_error)) {
          result->Error("HOTKEY_STATE_UNCERTAIN", cleanup_error);
          return;
        }
      }

      int candidate_id = next_global_hotkey_id_++;
      if (next_global_hotkey_id_ > 0xBFFF) {
        next_global_hotkey_id_ = 0xA500;
      }
      while (std::find(registered_global_hotkey_ids_.begin(),
                       registered_global_hotkey_ids_.end(), candidate_id) !=
             registered_global_hotkey_ids_.end()) {
        candidate_id = next_global_hotkey_id_++;
        if (next_global_hotkey_id_ > 0xBFFF) {
          next_global_hotkey_id_ = 0xA500;
        }
      }

      if (!RegisterHotKey(hwnd, candidate_id, modifiers | MOD_NOREPEAT,
                          virtual_key)) {
        const DWORD error = GetLastError();
        if (error == ERROR_HOTKEY_ALREADY_REGISTERED) {
          result->Error("HOTKEY_CONFLICT",
                        "The shortcut is already registered by Windows or another application.");
        } else {
          result->Error("HOTKEY_REGISTRATION_FAILED",
                        "Windows could not register the shortcut (error " +
                            std::to_string(error) + ").");
        }
        return;
      }
      registered_global_hotkey_ids_.push_back(candidate_id);

      if (active_global_hotkey_id_ != 0 &&
          !UnregisterHotKey(hwnd, active_global_hotkey_id_)) {
        const DWORD error = GetLastError();
        if (UnregisterHotKey(hwnd, candidate_id)) {
          registered_global_hotkey_ids_.erase(
              std::remove(registered_global_hotkey_ids_.begin(),
                          registered_global_hotkey_ids_.end(), candidate_id),
              registered_global_hotkey_ids_.end());
          result->Error("HOTKEY_UNREGISTER_FAILED",
                        "Windows could not release the previous shortcut (error " +
                            std::to_string(error) + "). The previous shortcut remains active.");
        } else {
          active_global_hotkey_id_ = 0;
          active_global_hotkey_modifiers_ = 0;
          active_global_hotkey_vk_ = 0;
          result->Error("HOTKEY_STATE_UNCERTAIN",
                        "Windows could not roll back the new registration. Retry the saved shortcut.");
        }
        return;
      }

      if (active_global_hotkey_id_ != 0) {
        registered_global_hotkey_ids_.erase(
            std::remove(registered_global_hotkey_ids_.begin(),
                        registered_global_hotkey_ids_.end(), active_global_hotkey_id_),
            registered_global_hotkey_ids_.end());
      }
      global_hotkey_window_ = hwnd;
      active_global_hotkey_id_ = candidate_id;
      active_global_hotkey_modifiers_ = modifiers;
      active_global_hotkey_vk_ = virtual_key;
      result->Success();
    } else if (call.method_name() == "unregisterGlobalHotkey") {
      std::string cleanup_error;
      if (UnregisterGlobalHotkeys(&cleanup_error)) {
        result->Success();
      } else {
        result->Error("HOTKEY_UNREGISTER_FAILED", cleanup_error);
      }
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
      bool immediate = false;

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
        auto imm_it = args.find(flutter::EncodableValue("immediate"));
        if (imm_it != args.end() && std::holds_alternative<bool>(imm_it->second)) {
          immediate = std::get<bool>(imm_it->second);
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

          bool is_docked = (position == "docked");
          RECT target_rect{target_x, target_y, target_x + target_w, target_y + target_h};

          // Cancel any in-flight glide
          CancelGlide("SUPERSEDED");

          RECT cur_rect{};
          GetWindowRect(hwnd, &cur_rect);

          bool same_rect = (cur_rect.left == target_rect.left && cur_rect.top == target_rect.top &&
                            cur_rect.right == target_rect.right && cur_rect.bottom == target_rect.bottom);

          if (immediate || same_rect || ShouldBypassWindowAnimation(hwnd)) {
            SnapWindowGeometry(hwnd, target_rect, is_docked);
            result->Success();
          } else {
            glide_start_rect_ = cur_rect;
            glide_target_rect_ = target_rect;
            glide_is_docked_ = is_docked;
            pending_latch_result_ = std::move(result);

            QueryPerformanceFrequency(&qpc_freq_);
            QueryPerformanceCounter(&qpc_start_);
            SetTimer(hwnd, TIMER_ID_GLIDE, 16, nullptr);
          }
        }
      }
    } else {
      result->NotImplemented();
    }
  });

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    first_frame_completed_ = true;
    if (!start_minimized_) {
      this->Show();
    }
    DeliverPendingInstanceSummon();
  });

  // Flutter can complete the first frame before the callback is registered.
  // Force a frame so startup and any queued summon can complete; the callback
  // keeps a minimized launch hidden until Dart applies its startup state.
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

void FlutterWindow::DeliverPendingInstanceSummon() {
  if (!pending_instance_summon_ || !first_frame_completed_ ||
      !window_channel_) {
    return;
  }
  pending_instance_summon_ = false;
  window_channel_->InvokeMethod("globalSummon", nullptr);
}

bool FlutterWindow::UnregisterGlobalHotkeys(std::string* error_message) {
  std::vector<int> retained_ids;
  std::string failures;
  for (const int id : registered_global_hotkey_ids_) {
    if (global_hotkey_window_ && UnregisterHotKey(global_hotkey_window_, id)) {
      continue;
    }

    const DWORD error = global_hotkey_window_ ? GetLastError()
                                               : ERROR_INVALID_WINDOW_HANDLE;
    retained_ids.push_back(id);
    if (!failures.empty()) failures += "; ";
    failures += "hotkey id " + std::to_string(id) +
                " remains tracked (Windows error " + std::to_string(error) + ")";
  }

  registered_global_hotkey_ids_ = std::move(retained_ids);
  const bool active_registration_retained =
      std::find(registered_global_hotkey_ids_.begin(),
                registered_global_hotkey_ids_.end(), active_global_hotkey_id_) !=
      registered_global_hotkey_ids_.end();
  if (!active_registration_retained) {
    active_global_hotkey_id_ = 0;
    active_global_hotkey_modifiers_ = 0;
    active_global_hotkey_vk_ = 0;
  }
  if (registered_global_hotkey_ids_.empty()) {
    global_hotkey_window_ = nullptr;
  }

  if (error_message) {
    if (failures.empty()) {
      error_message->clear();
    } else {
      *error_message = "Could not unregister all global shortcuts: " + failures;
      if (active_registration_retained) {
        *error_message +=
            ". The active shortcut could not be confirmed released; its state is uncertain.";
      } else {
        *error_message += ". No active shortcut remains; retry cleanup for retained registrations.";
      }
    }
  }
  return registered_global_hotkey_ids_.empty();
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
  std::string cleanup_error;
  if (!UnregisterGlobalHotkeys(&cleanup_error)) {
    const std::string diagnostic =
        "Piertanova best-effort hotkey cleanup failed during OnDestroy: " +
        cleanup_error + "\n";
    OutputDebugStringA(diagnostic.c_str());
  }
  CancelGlide("WINDOW_DESTROYED");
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
  if (message == WM_HOTKEY &&
      static_cast<int>(wparam) == active_global_hotkey_id_ &&
      active_global_hotkey_id_ != 0) {
    RestoreAndShowWindow(hwnd);
    if (flutter_controller_ && flutter_controller_->view()) {
      SetFocus(flutter_controller_->view()->GetNativeWindow());
    }
    if (window_channel_) {
      window_channel_->InvokeMethod("globalSummon", nullptr);
    }
    return 0;
  }

  if (message == WM_COPYDATA &&
      IsPiertanovaSummonCopyData(
          reinterpret_cast<const COPYDATASTRUCT*>(lparam), profile_id_)) {
    RestoreAndShowWindow(hwnd);
    pending_instance_summon_ = true;
    DeliverPendingInstanceSummon();
    return TRUE;
  }

  if (message == WM_DESTROY) {
    std::string cleanup_error;
    if (!UnregisterGlobalHotkeys(&cleanup_error)) {
      const std::string diagnostic =
          "Piertanova best-effort hotkey cleanup failed during WM_DESTROY: " +
          cleanup_error + "\n";
      OutputDebugStringA(diagnostic.c_str());
    }
  }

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
    case WM_TIMER: {
      if (wparam == TIMER_ID_GLIDE) {
        ProcessGlideTick(hwnd);
        return 0;
      }
      break;
    }

    case WM_ENTERSIZEMOVE: {
      CancelGlide("USER_DRAG");
      break;
    }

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
      if (force_close_) {
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        return 0;
      }
      // A taskbar/window-manager close is a real quit request. Let Dart run
      // the active-task warning and unload the model before forceClose.
      if (flutter_controller_ && window_channel_) {
        RestoreAndShowWindow(hwnd);
        window_channel_->InvokeMethod("requestQuit", nullptr);
      } else {
        // During startup there is no Dart handler yet, so fail closed by
        // terminating the native window instead of leaving a hidden process.
        force_close_ = true;
        DestroyWindow(hwnd);
        PostQuitMessage(0);
      }
      return 0;
    }
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
