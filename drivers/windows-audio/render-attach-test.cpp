#include "sysvad/APO/SwapAPO/CapyIORenderRing.h"
#include <cassert>
#include <string>
#include <thread>
#include <atomic>
#include <cstdio>

using namespace capyio::render_ring;

int main()
{
    const auto name = L"Local\\CapyIO.RenderAttach.Test." + std::to_wstring(GetCurrentProcessId());
    Producer producer(name.c_str());
    assert(!producer.Attach(48000, 2));
    const DWORD size = kHeaderSize + 2 * (sizeof(SlotHeader) + 256);
    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, size, name.c_str());
    assert(mapping && GetLastError() != ERROR_ALREADY_EXISTS);
    auto* view = static_cast<Header*>(MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size));
    assert(view);
    view->magic = kMagic;
    view->version = kVersion;
    view->header_size = kHeaderSize;
    view->total_size = size;
    view->slot_count = 2;
    view->slot_stride = sizeof(SlotHeader) + 256;
    view->payload_capacity = 256;
    view->sample_rate = 48000;
    view->channels = 2;
    view->sample_format = kSampleFormatFloat32Le;
    view->generation = 1;

    std::atomic<bool> running{true};
    std::thread audio([&] {
        const float samples[32] = {};
        while (running.load())
        {
            producer.TryWrite(samples, 16, 2, kUnityGainMillion);
            Sleep(1);
        }
    });
    for (int i = 0; i < 200 && InterlockedCompareExchange64(&view->produced_blocks, 0, 0) == 0; ++i)
        Sleep(10);
    assert(InterlockedCompareExchange64(&view->produced_blocks, 0, 0) > 0);
    running.store(false);
    audio.join();
    producer.Detach();
    UnmapViewOfFile(view);
    CloseHandle(mapping);

    // Repeated unlock must cancel a pending retry before the owner is destroyed.
    for (int i = 0; i < 50; ++i)
    {
        assert(!producer.Attach(48000, 2));
        producer.Detach();
    }
    assert(!producer.Attach(48000, 2));
    producer.Detach();
    std::puts("Render attachment retry and quiescent teardown passed");
}
