#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/encodable_value.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <shellapi.h>

#include <memory>
#include <string>
#include <vector>

#include "win32_window.h"

// System Tray and Menu IDs
constexpr UINT WM_TRAYICON = WM_USER + 200;
constexpr UINT ID_TRAY_SHOW = 1001;
constexpr UINT ID_TRAY_QUIT = 1002;

// Window Glide Animation Constants
constexpr UINT_PTR TIMER_ID_GLIDE = 101;
constexpr double GLIDE_DURATION_MS = 200.0;

/// Pure mathematical function computing eased window rect interpolation.
/// Guaranteed to be testable in isolation without HWND dependencies.
RECT CalculateGlideRect(const RECT& start_rect, const RECT& target_rect, double elapsed_ms, double duration_ms);

// A window that does nothing but host a Flutter view.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  explicit FlutterWindow(const flutter::DartProject& project,
                         std::wstring profile_id, bool start_minimized);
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
  bool UnregisterGlobalHotkeys(std::string* error_message);
  void DeliverPendingInstanceSummon();

  // Smooth window positioning and low-overhead degradation helpers
  bool ShouldBypassWindowAnimation(HWND hwnd);
  void SnapWindowGeometry(HWND hwnd, const RECT& target_rect, bool is_docked);
  void ProcessGlideTick(HWND hwnd);
  void CancelGlide(const char* reason);

  // The project to run.
  flutter::DartProject project_;
  std::wstring profile_id_;
  bool start_minimized_{false};

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  // Window control method channel
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> window_channel_;

  // System tray icon data
  NOTIFYICONDATAW nid_{};
  bool tray_initialized_{false};
  bool force_close_{false};
  bool first_frame_completed_{false};
  bool pending_instance_summon_{false};

  // RegisterHotKey registrations belong to this window and are released both
  // on explicit request and during native window destruction.
  HWND global_hotkey_window_{nullptr};
  int active_global_hotkey_id_{0};
  int next_global_hotkey_id_{0xA500};
  UINT active_global_hotkey_modifiers_{0};
  UINT active_global_hotkey_vk_{0};
  std::vector<int> registered_global_hotkey_ids_;

  // Window Glide state
  LARGE_INTEGER qpc_freq_{};
  LARGE_INTEGER qpc_start_{};
  RECT glide_start_rect_{};
  RECT glide_target_rect_{};
  bool glide_is_docked_{false};
  std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>> pending_latch_result_{nullptr};
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
