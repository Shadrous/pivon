#include <windows.h>

#include <iostream>
#include <string>

#include "instance_coordinator.h"

namespace {

struct WindowProfile {
  std::wstring id;
  int matched_summons{0};
  int observed_requests{0};
};

LRESULT CALLBACK TestWindowProc(HWND hwnd, UINT message, WPARAM wparam,
                                LPARAM lparam) {
  if (message == WM_NCCREATE) {
    const auto* create =
        reinterpret_cast<const CREATESTRUCTW*>(lparam);
    SetWindowLongPtrW(
        hwnd, GWLP_USERDATA,
        reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    return DefWindowProcW(hwnd, message, wparam, lparam);
  }
  if (message == WM_COPYDATA) {
    auto* profile = reinterpret_cast<WindowProfile*>(
        GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    const auto* data = reinterpret_cast<const COPYDATASTRUCT*>(lparam);
    if (profile != nullptr) {
      ++profile->observed_requests;
      if (IsPiertanovaSummonCopyData(data, profile->id)) {
        ++profile->matched_summons;
        return TRUE;
      }
    }
    return FALSE;
  }
  return DefWindowProcW(hwnd, message, wparam, lparam);
}

void Require(bool condition, const char* message) {
  if (!condition) {
    std::cerr << message << " (Windows error " << GetLastError() << ")\n";
    ExitProcess(1);
  }
}

HWND CreateProfileWindow(const wchar_t* window_class,
                         const wchar_t* window_title,
                         WindowProfile* profile) {
  return CreateWindowExW(0, window_class, window_title, WS_OVERLAPPEDWINDOW,
                         0, 0, 1, 1, nullptr, nullptr,
                         GetModuleHandleW(nullptr), profile);
}

}  // namespace

int wmain() {
  const std::wstring root_a =
      L"C:\\Users\\test\\AppData\\Local\\Piertanova\\Profiles\\A\\";
  const std::wstring root_a_case_variant =
      L"c:\\users\\test\\appdata\\local\\piertanova\\profiles\\a";
  const std::wstring root_b =
      L"C:\\Users\\test\\AppData\\Local\\Piertanova\\Profiles\\B";
  const std::wstring profile_a = ProfileIdentityForRoot(root_a);
  const std::wstring profile_a_same = ProfileIdentityForRoot(root_a_case_variant);
  const std::wstring profile_b = ProfileIdentityForRoot(root_b);
  Require(profile_a == profile_a_same,
          "same profile root should map to one normalized identity");
  Require(profile_a != profile_b,
          "different profile roots should be able to run independently");
  const std::wstring user_sid =
      L"S-1-5-21-" + std::to_wstring(GetCurrentProcessId()) + L"-100";
  Require(PerUserMutexName(user_sid, profile_a) ==
              PerUserMutexName(user_sid, profile_a_same),
          "same user and profile should share a mutex name");
  Require(PerUserMutexName(user_sid, profile_a) !=
              PerUserMutexName(user_sid, profile_b),
          "different profiles should use separate mutex names");

  const InstanceMutex profile_a_instance =
      AcquireInstanceMutex(PerUserMutexName(user_sid, profile_a));
  const InstanceMutex profile_b_instance =
      AcquireInstanceMutex(PerUserMutexName(user_sid, profile_b));
  Require(profile_a_instance.handle != nullptr &&
              !profile_a_instance.already_exists &&
              profile_b_instance.handle != nullptr &&
              !profile_b_instance.already_exists,
          "two profile identities should acquire independent instance locks");
  const InstanceMutex repeated_profile_a =
      AcquireInstanceMutex(PerUserMutexName(user_sid, profile_a));
  Require(repeated_profile_a.handle != nullptr &&
              repeated_profile_a.already_exists,
          "the same profile identity should share its instance lock");
  CloseHandle(repeated_profile_a.handle);
  CloseHandle(profile_b_instance.handle);
  CloseHandle(profile_a_instance.handle);

  const std::wstring mutex_name =
      L"Local\\Piertanova.StartupTest." +
      std::to_wstring(GetCurrentProcessId()) + L"." +
      std::to_wstring(GetTickCount64());
  const InstanceMutex first = AcquireInstanceMutex(mutex_name);
  Require(first.handle != nullptr && !first.already_exists,
          "first startup claim should create a new mutex");
  const InstanceMutex second = AcquireInstanceMutex(mutex_name);
  Require(second.handle != nullptr && second.already_exists,
          "second startup claim should detect the existing instance");

  constexpr wchar_t kTestClass[] = L"PiertanovaStartupForwardTestWindow";
  constexpr wchar_t kTestTitle[] = L"PiertanovaStartupForwardTest";
  WNDCLASSW window_class{};
  window_class.lpfnWndProc = TestWindowProc;
  window_class.hInstance = GetModuleHandleW(nullptr);
  window_class.lpszClassName = kTestClass;
  Require(RegisterClassW(&window_class) != 0,
          "test window class should register");

  WindowProfile wrong_profile{profile_a};
  WindowProfile selected_profile{profile_b};
  HWND wrong_window =
      CreateProfileWindow(kTestClass, kTestTitle, &wrong_profile);
  HWND selected_window =
      CreateProfileWindow(kTestClass, kTestTitle, &selected_profile);
  Require(wrong_window != nullptr && selected_window != nullptr,
          "profile test windows should be created");
  const bool forwarded =
      ForwardSummonToWindow(kTestClass, kTestTitle, profile_b, 1000);
  if (!forwarded) {
    std::cerr << "Forward diagnostics: wrong observed="
              << wrong_profile.observed_requests
              << ", selected observed=" << selected_profile.observed_requests
              << ", selected matched=" << selected_profile.matched_summons
              << "\n";
  }
  Require(forwarded,
          "second launch should forward to the matching profile window");
  Require(selected_profile.matched_summons == 1,
          "matching profile window should receive exactly one summon");
  Require(wrong_profile.matched_summons == 0,
          "different profile window must not receive the summon");

  COPYDATASTRUCT malformed{};
  malformed.dwData = PIERTANOVA_SUMMON_COPYDATA_ID;
  Require(!IsPiertanovaSummonCopyData(&malformed, profile_b),
          "malformed cross-process payload must be rejected");

  DestroyWindow(selected_window);
  DestroyWindow(wrong_window);
  UnregisterClassW(kTestClass, GetModuleHandleW(nullptr));
  CloseHandle(second.handle);
  CloseHandle(first.handle);
  std::cout << "Per-user/profile mutex and summon forwarding tests passed.\n";
  return 0;
}
