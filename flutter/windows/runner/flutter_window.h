#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/encodable_value.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <shellapi.h>

#include <memory>

#include "win32_window.h"

// System Tray and Menu IDs
constexpr UINT WM_TRAYICON = WM_USER + 200;
constexpr UINT ID_TRAY_SHOW = 1001;
constexpr UINT ID_TRAY_QUIT = 1002;

// A window that does nothing but host a Flutter view.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  explicit FlutterWindow(const flutter::DartProject& project);
  virtual ~FlutterWindow();

 protected:
  // Win32Window:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window, UINT const message, WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  void InitializeSystemTray(HWND hwnd);
  void RemoveSystemTray();
  void ShowTrayContextMenu(HWND hwnd);
  void RestoreAndShowWindow(HWND hwnd);

  // The project to run.
  flutter::DartProject project_;

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  // Window control method channel
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> window_channel_;

  // System tray icon data
  NOTIFYICONDATAW nid_{};
  bool tray_initialized_{false};
  bool force_close_{false};
};

#endif  // RUNNER_FLUTTER_WINDOW_H_

