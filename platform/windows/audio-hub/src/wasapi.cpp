#define NOMINMAX
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <audioclientactivationparams.h>
#include <audiopolicy.h>
#include <cfgmgr32.h>
#include <initguid.h>
#include <devpkey.h>
#include <functiondiscoverykeys_devpkey.h>
#include <wrl.h>
#include <algorithm>
#include <memory>
#include <string>

using Microsoft::WRL::ClassicCom;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::FtmBase;
using Microsoft::WRL::RuntimeClass;
using Microsoft::WRL::RuntimeClassFlags;
#define CHECK(expr)                                                            \
  do {                                                                         \
    HRESULT status = (expr);                                                   \
    if (FAILED(status))                                                        \
      return status;                                                           \
  } while (0)

struct Apartment {
  HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  ~Apartment() {
    if (SUCCEEDED(hr))
      CoUninitialize();
  }
};

class Activation final
    : public RuntimeClass<RuntimeClassFlags<ClassicCom>,
                          IActivateAudioInterfaceCompletionHandler, FtmBase> {
public:
  HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  ~Activation() {
    if (event)
      CloseHandle(event);
  }
  STDMETHOD(ActivateCompleted)(
      IActivateAudioInterfaceAsyncOperation *) override {
    SetEvent(event);
    return S_OK;
  }
};

struct Stream {
  Apartment apartment;
  ComPtr<IAudioClient> client;
  ComPtr<IAudioCaptureClient> capture;
  ComPtr<IAudioRenderClient> render;
  ComPtr<IAudioClock> clock;
  UINT64 frequency = 0;
  UINT32 capacity = 0;
  ~Stream() {
    if (client)
      client->Stop();
  }
};

static HRESULT devices(ComPtr<IMMDeviceEnumerator> &enumerator) {
  return CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                          IID_PPV_ARGS(&enumerator));
}
static bool virtual_endpoint(IMMDevice *device) {
  ComPtr<IPropertyStore> properties;
  PROPVARIANT instance{};
  DEVINST node;
  bool located =
      SUCCEEDED(device->OpenPropertyStore(STGM_READ, &properties)) &&
      SUCCEEDED(properties->GetValue(PKEY_Device_InstanceId, &instance)) &&
      instance.vt == VT_LPWSTR && instance.pwszVal &&
      CM_Locate_DevNodeW(&node, instance.pwszVal, CM_LOCATE_DEVNODE_NORMAL) ==
          CR_SUCCESS;
  PropVariantClear(&instance);
  if (!located) {
    // MMDevice can omit PKEY_Device_InstanceId for a registered SWD endpoint.
    LPWSTR id = nullptr;
    if (FAILED(device->GetId(&id)))
      return false;
    std::unique_ptr<WCHAR, decltype(&CoTaskMemFree)> endpoint(id, CoTaskMemFree);
    std::wstring instance_id = L"SWD\\MMDEVAPI\\";
    instance_id += endpoint.get();
    located = CM_Locate_DevNodeW(&node, instance_id.data(),
                                 CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS;
  }
  for (unsigned depth = 0; located && depth < 12; depth++) {
    WCHAR ids[4096]{};
    ULONG bytes = sizeof(ids) - 2 * sizeof(WCHAR);
    DEVPROPTYPE type = 0;
    if (CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_HardwareIds, &type,
                                 reinterpret_cast<BYTE *>(ids), &bytes,
                                 0) == CR_SUCCESS &&
        type == DEVPROP_TYPE_STRING_LIST) {
      for (const WCHAR *id = ids; *id; id += wcslen(id) + 1) {
        if (_wcsicmp(id, L"ROOT\\CapyIO_VirtualSpeaker") == 0)
          return true;
      }
    }
    DEVINST parent;
    located = CM_Get_Parent(&parent, node, 0) == CR_SUCCESS;
    if (located)
      node = parent;
  }
  return false;
}

static HRESULT physical_device(IMMDeviceEnumerator *devices, EDataFlow flow,
                               const WCHAR *saved, ComPtr<IMMDevice> &device) {
  if (SUCCEEDED(devices->GetDefaultAudioEndpoint(flow, eMultimedia, &device)) &&
      !virtual_endpoint(device.Get()))
    return S_OK;
  device.Reset();
  if (saved && flow == eRender) {
    DWORD state = 0;
    if (SUCCEEDED(devices->GetDevice(saved, &device)) &&
        SUCCEEDED(device->GetState(&state)) && state == DEVICE_STATE_ACTIVE &&
        !virtual_endpoint(device.Get()))
      return S_OK;
    device.Reset();
  }
  ComPtr<IMMDeviceCollection> candidates;
  CHECK(devices->EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE, &candidates));
  UINT count;
  CHECK(candidates->GetCount(&count));
  for (UINT i = 0; i < count; ++i) {
    CHECK(candidates->Item(i, &device));
    if (!virtual_endpoint(device.Get()))
      return S_OK;
    device.Reset();
  }
  return HRESULT_FROM_WIN32(ERROR_NOT_FOUND);
}

extern "C" HRESULT capy_audio_open(UINT mode, DWORD pid, const WCHAR *saved,
                                   Stream **result) {
  auto stream = std::make_unique<Stream>();
  CHECK(stream->apartment.hr);
  DWORD flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
  if (mode == 2 || mode == 3) {
    if (!pid)
      return E_INVALIDARG;
    AUDIOCLIENT_ACTIVATION_PARAMS params{};
    params.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
    params.ProcessLoopbackParams.TargetProcessId = pid;
    params.ProcessLoopbackParams.ProcessLoopbackMode =
        mode == 2 ? PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                  : PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE;
    PROPVARIANT value{};
    value.vt = VT_BLOB;
    value.blob.cbSize = sizeof(params);
    value.blob.pBlobData = reinterpret_cast<BYTE *>(&params);
    auto completion = Microsoft::WRL::Make<Activation>();
    if (!completion || !completion->event)
      return E_OUTOFMEMORY;
    ComPtr<IActivateAudioInterfaceAsyncOperation> op;
    CHECK(ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                                      __uuidof(IAudioClient), &value,
                                      completion.Get(), &op));
    if (WaitForSingleObject(completion->event, 3000) != WAIT_OBJECT_0)
      return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    HRESULT activated;
    ComPtr<IUnknown> unknown;
    CHECK(op->GetActivateResult(&activated, &unknown));
    CHECK(activated);
    CHECK(unknown.As(&stream->client));
    flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
  } else {
    ComPtr<IMMDeviceEnumerator> enumerator;
    CHECK(devices(enumerator));
    ComPtr<IMMDevice> device;
    CHECK(physical_device(enumerator.Get(), mode == 1 ? eCapture : eRender,
                          saved, device));
    CHECK(device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                           &stream->client));
  }
  WAVEFORMATEX fmt{WAVE_FORMAT_PCM, 2, 48000, 192000, 4, 16, 0};
  CHECK(stream->client->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200000, 0,
                                   &fmt, nullptr));
  CHECK(stream->client->GetBufferSize(&stream->capacity));
  if (mode == 0) {
    CHECK(stream->client->GetService(IID_PPV_ARGS(&stream->render)));
    CHECK(stream->client->GetService(IID_PPV_ARGS(&stream->clock)));
    CHECK(stream->clock->GetFrequency(&stream->frequency));
    if (!stream->frequency)
      return E_UNEXPECTED;
  } else {
    CHECK(stream->client->GetService(IID_PPV_ARGS(&stream->capture)));
  }
  CHECK(stream->client->Start());
  *result = stream.release();
  return S_OK;
}

extern "C" void capy_audio_close(Stream *stream) { delete stream; }
extern "C" HRESULT capy_audio_read(Stream *s, short *output, UINT capacity,
                                   UINT *frames) {
  *frames = 0;
  UINT32 next = 0;
  CHECK(s->capture->GetNextPacketSize(&next));
  if (!next)
    return S_OK;
  if (next > capacity)
    return HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
  BYTE *data = nullptr;
  DWORD flags = 0;
  UINT32 n = 0;
  CHECK(s->capture->GetBuffer(&data, &n, &flags, nullptr, nullptr));
  if (n > capacity) {
    s->capture->ReleaseBuffer(0);
    return E_BOUNDS;
  }
  if (flags & AUDCLNT_BUFFERFLAGS_SILENT)
    ZeroMemory(output, n * 4);
  else if (n)
    CopyMemory(output, data, n * 4);
  CHECK(s->capture->ReleaseBuffer(n));
  *frames = n;
  return S_OK;
}
extern "C" HRESULT capy_audio_space(Stream *s, UINT *available) {
  UINT32 used;
  CHECK(s->client->GetCurrentPadding(&used));
  *available = s->capacity - std::min(s->capacity, used);
  return S_OK;
}
extern "C" HRESULT capy_audio_write(Stream *s, const short *samples, UINT n) {
  BYTE *data;
  CHECK(s->render->GetBuffer(n, &data));
  CopyMemory(data, samples, n * 4);
  return s->render->ReleaseBuffer(n, 0);
}

extern "C" HRESULT capy_audio_processes(DWORD *pids, UINT cap, UINT *len) {
  Apartment apartment;
  if (FAILED(apartment.hr) && apartment.hr != RPC_E_CHANGED_MODE)
    return apartment.hr;
  *len = 0;
  ComPtr<IMMDeviceEnumerator> enumerator;
  CHECK(devices(enumerator));
  ComPtr<IMMDeviceCollection> endpoints;
  CHECK(
      enumerator->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, &endpoints));
  UINT count = 0;
  CHECK(endpoints->GetCount(&count));
  for (UINT i = 0; i < count; i++) {
    ComPtr<IMMDevice> device;
    ComPtr<IAudioSessionManager2> manager;
    ComPtr<IAudioSessionEnumerator> sessions;
    if (FAILED(endpoints->Item(i, &device)) ||
        FAILED(device->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL,
                                nullptr, &manager)) ||
        FAILED(manager->GetSessionEnumerator(&sessions)))
      continue;
    int sessionCount = 0;
    CHECK(sessions->GetCount(&sessionCount));
    for (int j = 0; j < sessionCount && *len < cap; j++) {
      ComPtr<IAudioSessionControl> session;
      ComPtr<IAudioSessionControl2> info;
      AudioSessionState state;
      DWORD pid = 0;
      if (SUCCEEDED(sessions->GetSession(j, &session)) &&
          SUCCEEDED(session->GetState(&state)) &&
          state == AudioSessionStateActive && SUCCEEDED(session.As(&info)) &&
          SUCCEEDED(info->GetProcessId(&pid)) && pid &&
          std::find(pids, pids + *len, pid) == pids + *len)
        pids[(*len)++] = pid;
    }
  }
  return S_OK;
}

extern "C" HRESULT capy_audio_endpoint(int capture, int role, WCHAR *out, UINT cap) {
  Apartment apartment;
  if (FAILED(apartment.hr) && apartment.hr != RPC_E_CHANGED_MODE)
    return apartment.hr;
  ComPtr<IMMDeviceEnumerator> enumerator;
  CHECK(devices(enumerator));
  ComPtr<IMMDevice> device;
  const EDataFlow flow = capture ? eCapture : eRender;
  if (role < 0) {
    ComPtr<IMMDeviceCollection> collection;
    CHECK(enumerator->EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE,
                                         &collection));
    UINT count;
    CHECK(collection->GetCount(&count));
    for (UINT i = 0; i < count; i++) {
      ComPtr<IMMDevice> candidate;
      CHECK(collection->Item(i, &candidate));
      if (virtual_endpoint(candidate.Get())) {
        if (device)
          return HRESULT_FROM_WIN32(ERROR_DUP_NAME);
        device = candidate;
      }
    }
    if (!device)
      return HRESULT_FROM_WIN32(ERROR_NOT_FOUND);
  } else {
    CHECK(enumerator->GetDefaultAudioEndpoint(flow, static_cast<ERole>(role),
                                              &device));
  }
  LPWSTR id = nullptr;
  CHECK(device->GetId(&id));
  HRESULT hr = wcscpy_s(out, cap, id) == 0 ? S_OK : E_BOUNDS;
  CoTaskMemFree(id);
  return hr;
}

// IPolicyConfig is a current-user COM ABI, absent from the public SDK.
struct __declspec(uuid("f8679f50-850a-41cf-9c72-430f290290c8")) Policy
    : IUnknown {
  virtual HRESULT STDMETHODCALLTYPE GetMixFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE ResetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetProcessingPeriod() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetProcessingPeriod() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetShareMode() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetShareMode() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetPropertyValue() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetPropertyValue() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetDefaultEndpoint(LPCWSTR, ERole) = 0;
};
extern "C" HRESULT capy_audio_set_endpoint(int role, const WCHAR *id) {
  Apartment apartment;
  if (FAILED(apartment.hr) && apartment.hr != RPC_E_CHANGED_MODE)
    return apartment.hr;
  static const CLSID policyClass = {
      0x870af99c,
      0x171d,
      0x4f9e,
      {0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9}};
  ComPtr<Policy> policy;
  CHECK(CoCreateInstance(policyClass, nullptr, CLSCTX_INPROC_SERVER,
                         IID_PPV_ARGS(&policy)));
  return policy->SetDefaultEndpoint(id, static_cast<ERole>(role));
}

extern "C" BOOL capy_audio_process_name(DWORD pid, WCHAR *name, DWORD cap) {
  HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (!process)
    return FALSE;
  WCHAR path[2048];
  DWORD n = 2048;
  BOOL ok = QueryFullProcessImageNameW(process, 0, path, &n);
  CloseHandle(process);
  if (!ok)
    return FALSE;
  const WCHAR *slash = wcsrchr(path, L'\\');
  return wcscpy_s(name, cap, slash ? slash + 1 : path) == 0;
}

extern "C" HRESULT capy_audio_clock(Stream *s, UINT64 *micros) {
  UINT64 position;
  CHECK(s->clock->GetPosition(&position, nullptr));
  *micros = static_cast<UINT64>(position * (1000000.0 / s->frequency));
  return S_OK;
}
