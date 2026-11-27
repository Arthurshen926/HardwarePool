#include "CapyIORenderRing.h"

#include <limits>

namespace capyio::render_ring
{
Producer::~Producer() noexcept
{
    Detach();
}

bool Producer::Attach(std::uint32_t sample_rate, std::uint32_t channels) noexcept
{
    Detach();
    sample_rate_ = sample_rate;
    channels_ = channels;
    if (TryAttach())
    {
        return true;
    }
    retry_timer_ = CreateThreadpoolTimer(RetryAttach, this, nullptr);
    if (retry_timer_ != nullptr)
    {
        // Retry outside APOProcess. A negative due time is relative, in 100 ns.
        LARGE_INTEGER delay;
        delay.QuadPart = -2'500'000;
        FILETIME due = {delay.LowPart, static_cast<DWORD>(delay.HighPart)};
        SetThreadpoolTimer(retry_timer_, &due, 250, 0);
    }
    return false;
}

void CALLBACK Producer::RetryAttach(PTP_CALLBACK_INSTANCE, void* context, PTP_TIMER) noexcept
{
    auto* self = static_cast<Producer*>(context);
    if (!TryAcquireSRWLockExclusive(&self->attach_lock_))
    {
        return;
    }
    if (self->published_header_.load(std::memory_order_acquire) == nullptr)
    {
        self->TryAttach();
    }
    ReleaseSRWLockExclusive(&self->attach_lock_);
}

bool Producer::TryAttach() noexcept
{
    mapping_ = OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, FALSE, mapping_name_);
    if (mapping_ == nullptr)
    {
        return false;
    }

    view_ = static_cast<std::uint8_t*>(MapViewOfFile(mapping_, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0));
    if (view_ == nullptr)
    {
        CloseHandle(mapping_);
        mapping_ = nullptr;
        return false;
    }

    header_ = reinterpret_cast<Header*>(view_);
    InterlockedIncrement64(&header_->attach_attempts);
    InterlockedExchange(&header_->last_sample_rate, static_cast<LONG>(sample_rate_));
    InterlockedExchange(&header_->last_channels, static_cast<LONG>(channels_));
    InterlockedExchange(&header_->last_stage, 1);
    InterlockedExchange(&header_->last_error, ERROR_SUCCESS);
    if (!Validate(sample_rate_, channels_))
    {
        InterlockedExchange(&header_->last_stage, 2);
        InterlockedExchange(&header_->last_error, ERROR_INVALID_DATA);
        ReleaseMapping();
        return false;
    }

    InterlockedIncrement64(&header_->attach_successes);
    InterlockedExchange(&header_->last_stage, 3);
    published_header_.store(header_, std::memory_order_release);
    return true;
}

void Producer::Detach() noexcept
{
    // UnlockForProcess runs after APOProcess has quiesced. Drain the non-realtime
    // attach callback before freeing anything it can publish or access.
    if (retry_timer_ != nullptr)
    {
        SetThreadpoolTimer(retry_timer_, nullptr, 0, 0);
        WaitForThreadpoolTimerCallbacks(retry_timer_, TRUE);
        CloseThreadpoolTimer(retry_timer_);
        retry_timer_ = nullptr;
    }
    published_header_.store(nullptr, std::memory_order_release);
    ReleaseMapping();
}

void Producer::ReleaseMapping() noexcept
{
    header_ = nullptr;
    if (view_ != nullptr)
    {
        UnmapViewOfFile(view_);
        view_ = nullptr;
    }
    if (mapping_ != nullptr)
    {
        CloseHandle(mapping_);
        mapping_ = nullptr;
    }
}

bool Producer::Validate(std::uint32_t sample_rate, std::uint32_t channels) const noexcept
{
    if (header_ == nullptr || header_->magic != kMagic || header_->version != kVersion ||
        header_->header_size != kHeaderSize || header_->sample_rate != sample_rate ||
        header_->channels != channels ||
        header_->sample_format != kSampleFormatFloat32Le || header_->slot_count < 2 ||
        header_->slot_count > kMaxSlots || header_->payload_capacity == 0 ||
        header_->payload_capacity > kMaxPayloadBytes || header_->slot_stride < sizeof(SlotHeader) ||
        header_->slot_stride - sizeof(SlotHeader) < header_->payload_capacity)
    {
        return false;
    }

    const std::uint64_t slots_bytes =
        static_cast<std::uint64_t>(header_->slot_count) * header_->slot_stride;
    const std::uint64_t required = static_cast<std::uint64_t>(header_->header_size) + slots_bytes;
    return required <= header_->total_size && required <= (std::numeric_limits<std::uint32_t>::max)();
}

void Producer::CountDrop() noexcept
{
    if (header_ != nullptr)
    {
        InterlockedIncrement64(&header_->dropped_blocks);
    }
}

void Producer::TryWrite(
    const float* samples,
    std::uint32_t frame_count,
    std::uint32_t channels,
    LONG gain_million) noexcept
{
    if (published_header_.load(std::memory_order_acquire) == nullptr)
    {
        return;
    }
    if (header_ == nullptr || samples == nullptr || channels != header_->channels || frame_count == 0)
    {
        return;
    }

    const std::uint64_t byte_count64 =
        static_cast<std::uint64_t>(frame_count) * channels * sizeof(float);
    if (byte_count64 > header_->payload_capacity || byte_count64 > (std::numeric_limits<std::uint32_t>::max)())
    {
        CountDrop();
        return;
    }

    const LONG64 write = InterlockedCompareExchange64(&header_->write_sequence, 0, 0);
    const LONG64 read = InterlockedCompareExchange64(&header_->read_sequence, 0, 0);
    if (write < 0 || read < 0 || write < read ||
        static_cast<std::uint64_t>(write - read) >= header_->slot_count)
    {
        CountDrop();
        return;
    }

    const std::uint64_t slot_index = static_cast<std::uint64_t>(write) % header_->slot_count;
    std::uint8_t* slot_base = view_ + header_->header_size + slot_index * header_->slot_stride;
    auto* slot = reinterpret_cast<SlotHeader*>(slot_base);
    slot->generation = header_->generation;
    slot->byte_count = static_cast<std::uint32_t>(byte_count64);
    slot->frame_count = frame_count;
    auto* destination = reinterpret_cast<float*>(slot_base + sizeof(SlotHeader));
    const std::uint32_t sample_count = frame_count * channels;
    if (gain_million <= 0)
    {
        ZeroMemory(destination, static_cast<SIZE_T>(byte_count64));
    }
    else if (gain_million >= kUnityGainMillion)
    {
        CopyMemory(destination, samples, static_cast<SIZE_T>(byte_count64));
    }
    else
    {
        const float gain = static_cast<float>(gain_million) /
                           static_cast<float>(kUnityGainMillion);
        for (std::uint32_t index = 0; index < sample_count; ++index)
        {
            destination[index] = samples[index] * gain;
        }
    }

    MemoryBarrier();
    InterlockedExchange64(&header_->write_sequence, write + 1);
    InterlockedIncrement64(&header_->produced_blocks);
}
} // namespace capyio::render_ring
