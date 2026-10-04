#ifndef RUNNER_INSTANCE_COORDINATOR_H_
#define RUNNER_INSTANCE_COORDINATOR_H_

#include <windows.h>

#include <cstddef>
#include <cstdint>
#include <string>

constexpr ULONG_PTR PIERTANOVA_SUMMON_COPYDATA_ID = 0x50494552;
constexpr ULONG PIERTANOVA_SUMMON_PROTOCOL_VERSION = 1;
constexpr std::size_t PIERTANOVA_PROFILE_ID_LENGTH = 17;

struct InstanceMutex {
  HANDLE handle{nullptr};
  bool already_exists{false};
  DWORD error{ERROR_SUCCESS};
  std::wstring profile_id;
};

std::wstring ProfileIdentityForRoot(const std::wstring& profile_root);
std::wstring PerUserMutexName(const std::wstring& user_sid,
                              const std::wstring& profile_id);
// Uses the caller's default security descriptor so only this user's token can
// open the per-user instance object.
InstanceMutex AcquireInstanceMutex(const std::wstring& name) noexcept;
InstanceMutex AcquirePerUserInstanceMutex() noexcept;

// Sends the WM_COPYDATA summon request to a known window. A false result means
// no compatible target window acknowledged it within the bounded wait.
bool ForwardSummonToWindow(const wchar_t* window_class,
                           const wchar_t* window_title,
                           const std::wstring& profile_id,
                           DWORD timeout_ms) noexcept;

bool IsPiertanovaSummonCopyData(const COPYDATASTRUCT* data,
                                const std::wstring& profile_id) noexcept;

#endif  // RUNNER_INSTANCE_COORDINATOR_H_
