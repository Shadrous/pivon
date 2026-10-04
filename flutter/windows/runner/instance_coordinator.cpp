#include "instance_coordinator.h"

#include <sddl.h>
#include <shlobj.h>
#include <windows.h>

#include <cwchar>
#include <iomanip>
#include <iterator>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

namespace {

struct SummonRequest {
  ULONG protocol_version;
  wchar_t profile_id[PIERTANOVA_PROFILE_ID_LENGTH + 1];
};

std::wstring CurrentUserSid() {
  HANDLE token = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
    return {};
  }
  const auto close_token = std::unique_ptr<void, decltype(&CloseHandle)>(
      token, &CloseHandle);

  DWORD required_bytes = 0;
  GetTokenInformation(token, TokenUser, nullptr, 0, &required_bytes);
  if (required_bytes == 0) {
    return {};
  }
  std::vector<unsigned char> buffer(required_bytes);
  if (!GetTokenInformation(token, TokenUser, buffer.data(), required_bytes,
                           &required_bytes)) {
    return {};
  }

  auto* token_user = reinterpret_cast<TOKEN_USER*>(buffer.data());
  LPWSTR sid_text = nullptr;
  if (!ConvertSidToStringSidW(token_user->User.Sid, &sid_text)) {
    return {};
  }
  std::wstring sid(sid_text);
  LocalFree(sid_text);
  return sid;
}

std::wstring LocalApplicationProfileRoot() {
  const DWORD required = GetEnvironmentVariableW(L"LOCALAPPDATA", nullptr, 0);
  std::wstring root;
  if (required > 1) {
    std::vector<wchar_t> buffer(required);
    const DWORD copied =
        GetEnvironmentVariableW(L"LOCALAPPDATA", buffer.data(), required);
    if (copied > 0 && copied < required) {
      root.assign(buffer.data(), copied);
    }
  }
  if (root.empty()) {
    wchar_t local_app_data[MAX_PATH]{};
    if (FAILED(SHGetFolderPathW(nullptr, CSIDL_LOCAL_APPDATA, nullptr,
                                SHGFP_TYPE_CURRENT, local_app_data))) {
      return {};
    }
    root.assign(local_app_data);
  }
  while (!root.empty() && (root.back() == L'\\' || root.back() == L'/')) {
    root.pop_back();
  }
  root += L"\\Piertanova";

  DWORD full_path_length = GetFullPathNameW(root.c_str(), 0, nullptr, nullptr);
  if (full_path_length == 0) {
    return {};
  }
  std::vector<wchar_t> full_path(full_path_length + 1);
  const DWORD full_path_copied =
      GetFullPathNameW(root.c_str(), static_cast<DWORD>(full_path.size()),
                       full_path.data(), nullptr);
  if (full_path_copied == 0 || full_path_copied >= full_path.size()) {
    return {};
  }
  return std::wstring(full_path.data(), full_path_copied);
}

bool SendSummon(HWND window, const std::wstring& profile_id,
                DWORD timeout_ms) {
  SummonRequest request{};
  request.protocol_version = PIERTANOVA_SUMMON_PROTOCOL_VERSION;
  wcsncpy_s(request.profile_id, profile_id.c_str(), _TRUNCATE);
  COPYDATASTRUCT data{};
  data.dwData = PIERTANOVA_SUMMON_COPYDATA_ID;
  data.cbData = sizeof(request);
  data.lpData = &request;

  DWORD_PTR acknowledgement = 0;
  const LRESULT sent = SendMessageTimeoutW(
      window, WM_COPYDATA, 0, reinterpret_cast<LPARAM>(&data),
      SMTO_ABORTIFHUNG | SMTO_BLOCK, timeout_ms, &acknowledgement);
  return sent != 0 && acknowledgement == TRUE;
}

bool TrySummonMatchingWindow(const wchar_t* window_class,
                             const wchar_t* window_title,
                             const std::wstring& profile_id,
                             DWORD timeout_ms) {
  // FindWindowEx includes hidden top-level windows. EnumWindows can omit a
  // startup-minimized or tray-hidden window, leaving its second launch unable
  // to discover and summon it.
  HWND previous = nullptr;
  while (HWND window = FindWindowExW(nullptr, previous, window_class,
                                     window_title)) {
    previous = window;
    if (SendSummon(window, profile_id, timeout_ms)) {
      return true;
    }
  }
  return false;
}

}  // namespace

std::wstring ProfileIdentityForRoot(const std::wstring& profile_root) {
  std::wstring normalized(profile_root);
  while (!normalized.empty() &&
         (normalized.back() == L'\\' || normalized.back() == L'/')) {
    normalized.pop_back();
  }
  if (!normalized.empty()) {
    CharUpperBuffW(normalized.data(), static_cast<DWORD>(normalized.size()));
  }

  // A stable path hash keeps the mutex and window payload compact while
  // distinguishing separate user-selected storage profiles.
  std::uint64_t hash = 14695981039346656037ULL;
  for (const wchar_t character : normalized) {
    hash ^= static_cast<std::uint16_t>(character);
    hash *= 1099511628211ULL;
  }
  std::wostringstream identity;
  identity << L'P' << std::hex << std::setw(16) << std::setfill(L'0') << hash;
  return identity.str();
}

std::wstring PerUserMutexName(const std::wstring& user_sid,
                              const std::wstring& profile_id) {
  return L"Global\\Piertanova.GUI." + user_sid + L"." + profile_id;
}

InstanceMutex AcquireInstanceMutex(const std::wstring& name) noexcept {
  SetLastError(ERROR_SUCCESS);
  HANDLE mutex = CreateMutexW(nullptr, FALSE, name.c_str());
  const DWORD error = GetLastError();
  if (mutex == nullptr) {
    return {nullptr, false, error, {}};
  }
  return {mutex, error == ERROR_ALREADY_EXISTS, ERROR_SUCCESS, {}};
}

InstanceMutex AcquirePerUserInstanceMutex() noexcept {
  try {
    const std::wstring sid = CurrentUserSid();
    const std::wstring profile_root = LocalApplicationProfileRoot();
    if (sid.empty() || profile_root.empty()) {
      const DWORD error = GetLastError();
      return {nullptr, false,
              error == ERROR_SUCCESS ? ERROR_INVALID_DATA : error, {}};
    }
    const std::wstring profile_id = ProfileIdentityForRoot(profile_root);
    const std::wstring name = PerUserMutexName(sid, profile_id);
    InstanceMutex mutex = AcquireInstanceMutex(name);
    mutex.profile_id = profile_id;
    return mutex;
  } catch (...) {
    return {nullptr, false, ERROR_NOT_ENOUGH_MEMORY, {}};
  }
}

bool ForwardSummonToWindow(const wchar_t* window_class,
                           const wchar_t* window_title,
                           const std::wstring& profile_id,
                           DWORD timeout_ms) noexcept {
  if (window_class == nullptr || window_title == nullptr ||
      profile_id.size() != PIERTANOVA_PROFILE_ID_LENGTH) {
    return false;
  }
  try {
    const ULONGLONG deadline = GetTickCount64() + timeout_ms;
    do {
      if (TrySummonMatchingWindow(window_class, window_title, profile_id, 500)) {
        return true;
      }
      Sleep(50);
    } while (GetTickCount64() < deadline);
  } catch (...) {
    return false;
  }
  return false;
}

bool IsPiertanovaSummonCopyData(const COPYDATASTRUCT* data,
                                const std::wstring& profile_id) noexcept {
  if (data == nullptr || data->dwData != PIERTANOVA_SUMMON_COPYDATA_ID ||
      data->lpData == nullptr || data->cbData != sizeof(SummonRequest) ||
      profile_id.size() != PIERTANOVA_PROFILE_ID_LENGTH) {
    return false;
  }
  const auto* request = static_cast<const SummonRequest*>(data->lpData);
  return request->protocol_version == PIERTANOVA_SUMMON_PROTOCOL_VERSION &&
         wcsncmp(request->profile_id, profile_id.c_str(),
                 PIERTANOVA_PROFILE_ID_LENGTH + 1) == 0;
}
