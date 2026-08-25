#include "flutter_window.h"

#include <optional>

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>

#include "flutter/generated_plugin_registrant.h"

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
      DestroyWindow(hwnd);
      PostQuitMessage(0);
      result->Success();
    } else if (call.method_name() == "isMaximized") {
      result->Success(flutter::EncodableValue(IsZoomed(hwnd) != 0));
    } else if (call.method_name() == "latchWindow") {
      std::string position = "right";
      int target_w = 460;
      int target_h = 0;

      if (call.arguments() && std::holds_alternative<flutter::EncodableMap>(*call.arguments())) {
        const auto& args = std::get<flutter::EncodableMap>(*call.arguments());
        auto pos_it = args.find(flutter::EncodableValue("position"));
        if (pos_it != args.end() && std::holds_alternative<std::string>(pos_it->second)) {
          position = std::get<std::string>(pos_it->second);
        }
        auto w_it = args.find(flutter::EncodableValue("width"));
        if (w_it != args.end() && std::holds_alternative<int>(w_it->second)) {
          target_w = std::get<int>(w_it->second);
        }
        auto h_it = args.find(flutter::EncodableValue("height"));
        if (h_it != args.end() && std::holds_alternative<int>(h_it->second)) {
          target_h = std::get<int>(h_it->second);
        }
      }

      HMONITOR monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
      if (monitor) {
        MONITORINFO info{};
        info.cbSize = sizeof(MONITORINFO);
        if (GetMonitorInfo(monitor, &info)) {
          int screen_w = info.rcWork.right - info.rcWork.left;
          int screen_h = info.rcWork.bottom - info.rcWork.top;
          int x = info.rcWork.left;
          int y = info.rcWork.top;
          int w = target_w > 0 ? target_w : 460;
          int h = (target_h > 0 && target_h < screen_h) ? target_h : screen_h;

          if (position == "right") {
            x = info.rcWork.right - w;
            y = info.rcWork.top;
            h = screen_h;
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
          } else if (position == "left") {
            x = info.rcWork.left;
            y = info.rcWork.top;
            h = screen_h;
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
          } else if (position == "center") {
            w = target_w > 0 ? target_w : 720;
            h = target_h > 0 ? target_h : 140;
            x = info.rcWork.left + (screen_w - w) / 2;
            y = info.rcWork.top + (screen_h - h) / 3;
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
          } else if (position == "docked") {
            w = target_w > 0 ? target_w : 1080;
            h = target_h > 0 ? target_h : 720;
            x = info.rcWork.left + (screen_w - w) / 2;
            y = info.rcWork.top + (screen_h - h) / 2;
            SetWindowPos(hwnd, HWND_NOTOPMOST, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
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

  return true;
}

void FlutterWindow::OnDestroy() {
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
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
