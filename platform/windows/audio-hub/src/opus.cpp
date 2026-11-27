#include <windows.h>
#include <memory>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
#include <wrl/client.h>
using Microsoft::WRL::ComPtr;
#define CHECK(expr)                                                            \
  do {                                                                         \
    HRESULT hr_ = (expr);                                                      \
    if (FAILED(hr_))                                                           \
      return hr_;                                                              \
  } while (0)

struct Codec {
  HRESULT apartment = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  HRESULT mf = MFStartup(MF_VERSION, MFSTARTUP_LITE);
  ComPtr<IMFTransform> transform;
  ComPtr<IMFSample> scratch;
  bool encode = false;
  bool hifi = false;
  unsigned channels = 0;
  bool floating = false;
  ~Codec() {
    scratch.Reset();
    transform.Reset();
    if (SUCCEEDED(mf))
      MFShutdown();
    if (SUCCEEDED(apartment))
      CoUninitialize();
  }
};
static HRESULT type(IMFMediaType **result, bool opus, UINT channels, bool hifi) {
  ComPtr<IMFMediaType> t;
  CHECK(MFCreateMediaType(&t));
  CHECK(t->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio));
  CHECK(
      t->SetGUID(MF_MT_SUBTYPE, opus ? MFAudioFormat_Opus : MFAudioFormat_PCM));
  CHECK(t->SetUINT32(MF_MT_AUDIO_NUM_CHANNELS, channels));
  CHECK(t->SetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000));
  CHECK(t->SetUINT32(MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                     opus ? (hifi ? 16000 * channels : 8000) : 96000 * channels));
  if (!opus) {
    CHECK(t->SetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, 16));
    CHECK(t->SetUINT32(MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2));
  } else {
    BYTE head[19] = {'O', 'p', 'u',  's',  'H',
                     'e', 'a', 'd',  1,    static_cast<BYTE>(channels),
                     0,   0,   0x80, 0xbb, 0,
                     0,   0,   0,    0};
    CHECK(t->SetBlob(MF_MT_USER_DATA, head, sizeof(head)));
  }
  *result = t.Detach();
  return S_OK;
}
static HRESULT configure(Codec *c, IMFActivate *activation) {
  CHECK(activation->ActivateObject(IID_PPV_ARGS(&c->transform)));
  ComPtr<IMFMediaType> pcm, opus;
  CHECK(type(&pcm, false, c->channels, c->hifi));
  CHECK(type(&opus, true, c->channels, c->hifi));
  if (c->encode) {
    CHECK(c->transform->SetOutputType(0, opus.Get(), 0));
    CHECK(c->transform->SetInputType(0, pcm.Get(), 0));
  } else {
    CHECK(c->transform->SetInputType(0, opus.Get(), 0));
    if (FAILED(c->transform->SetOutputType(0, pcm.Get(), 0))) {
      for (DWORD i = 0;; i++) {
        ComPtr<IMFMediaType> t;
        CHECK(c->transform->GetOutputAvailableType(0, i, &t));
        GUID format;
        UINT32 channels, rate, bits;
        if (FAILED(t->GetGUID(MF_MT_SUBTYPE, &format)) ||
            FAILED(t->GetUINT32(MF_MT_AUDIO_NUM_CHANNELS, &channels)) ||
            FAILED(t->GetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, &rate)) ||
            FAILED(t->GetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, &bits)) ||
            rate != 48000 || channels != c->channels ||
            !(format == MFAudioFormat_PCM && bits == 16 ||
              format == MFAudioFormat_Float && bits == 32))
          continue;
        if (SUCCEEDED(c->transform->SetOutputType(0, t.Get(), 0))) {
          c->floating = format == MFAudioFormat_Float;
          break;
        }
      }
    }
  }
  CHECK(c->transform->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0));
  return c->transform->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
}
extern "C" HRESULT capy_opus_open(BOOL encode, UINT channels, BOOL hifi, Codec **out) {
  if (channels < 1 || channels > 2)
    return E_INVALIDARG;
  auto c = std::make_unique<Codec>();
  if (FAILED(c->apartment) && c->apartment != RPC_E_CHANGED_MODE)
    return c->apartment;
  CHECK(c->mf);
  c->channels = channels;
  c->hifi = hifi != FALSE;
  c->encode = encode != FALSE;
  IMFActivate **items = nullptr;
  UINT32 count = 0;
  MFT_REGISTER_TYPE_INFO info = {MFMediaType_Audio, MFAudioFormat_Opus};
  CHECK(MFTEnumEx(
      encode ? MFT_CATEGORY_AUDIO_ENCODER : MFT_CATEGORY_AUDIO_DECODER,
      MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT |
          MFT_ENUM_FLAG_SORTANDFILTER,
      encode ? nullptr : &info, encode ? &info : nullptr, &items, &count));
  HRESULT hr = MF_E_TOPO_CODEC_NOT_FOUND;
  for (UINT32 i = 0; i < count; i++) {
    if (FAILED(hr)) {
      c->transform.Reset();
      hr = configure(c.get(), items[i]);
      if (FAILED(hr))
        items[i]->ShutdownObject();
    }
    items[i]->Release();
  }
  CoTaskMemFree(items);
  CHECK(hr);
  *out = c.release();
  return S_OK;
}
static HRESULT sample(DWORD capacity, IMFSample **out) {
  ComPtr<IMFSample> s;
  ComPtr<IMFMediaBuffer> b;
  CHECK(MFCreateSample(&s));
  CHECK(MFCreateMemoryBuffer(capacity, &b));
  CHECK(s->AddBuffer(b.Get()));
  *out = s.Detach();
  return S_OK;
}
extern "C" HRESULT capy_opus_process(Codec *c, const BYTE *input, UINT len,
                                     BYTE *out, UINT cap, UINT64 pts,
                                     UINT *size) {
  if (pts > INT64_MAX / 10 || len > 3840)
    return E_INVALIDARG;
  ComPtr<IMFSample> in;
  CHECK(sample(len, &in));
  ComPtr<IMFMediaBuffer> b;
  CHECK(in->GetBufferByIndex(0, &b));
  BYTE *data;
  CHECK(b->Lock(&data, nullptr, nullptr));
  CopyMemory(data, input, len);
  CHECK(b->Unlock());
  CHECK(b->SetCurrentLength(len));
  CHECK(in->SetSampleTime(pts * 10));
  CHECK(in->SetSampleDuration(200000));
  CHECK(c->transform->ProcessInput(0, in.Get(), 0));
  MFT_OUTPUT_STREAM_INFO info{};
  CHECK(c->transform->GetOutputStreamInfo(0, &info));
  ComPtr<IMFSample> provided;
  if (!(info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES)) {
    if (info.cbSize > 1024 * 1024)
      return E_BOUNDS;
    if (!c->scratch) {
      CHECK(sample(max(info.cbSize, 8192u), &c->scratch));
    }
    provided = c->scratch;
    ComPtr<IMFMediaBuffer> empty;
    CHECK(provided->GetBufferByIndex(0, &empty));
    CHECK(empty->SetCurrentLength(0));
  }
  MFT_OUTPUT_DATA_BUFFER buffer{0, provided.Get(), 0, nullptr};
  DWORD status = 0;
  HRESULT hr = c->transform->ProcessOutput(0, 1, &buffer, &status);
  if (buffer.pEvents)
    buffer.pEvents->Release();
  ComPtr<IMFSample> actual;
  if (buffer.pSample != provided.Get())
    actual.Attach(buffer.pSample);
  else
    actual = provided;
  CHECK(hr);
  if (!actual)
    return E_UNEXPECTED;
  ComPtr<IMFMediaBuffer> output;
  CHECK(actual->ConvertToContiguousBuffer(&output));
  DWORD bytes;
  CHECK(output->Lock(&data, nullptr, &bytes));
  if (c->floating) {
    if (bytes % 4 || bytes / 2 > cap)
      hr = E_BOUNDS;
    else {
      for (UINT i = 0; i < bytes / 4; i++) {
        float f;
        CopyMemory(&f, data + i * 4, 4);
        short v =
            static_cast<short>(max(-32768.0f, min(32767.0f, f * 32768.0f)));
        CopyMemory(out + i * 2, &v, 2);
      }
      *size = bytes / 2;
    }
  } else if (bytes <= cap) {
    CopyMemory(out, data, bytes);
    *size = bytes;
  } else {
    hr = E_BOUNDS;
  }
  output->Unlock();
  return hr;
}
extern "C" void capy_opus_close(Codec *c) { delete c; }
