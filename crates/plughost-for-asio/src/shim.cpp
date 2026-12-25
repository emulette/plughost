// The C++ class of an ASIO driver as plain functions, and the calls a driver makes as functions that
// Rust defines. Only this file knows what the SDK declares: `shim.rs` declares what crosses, and the
// numbers that name something are of this file's own enumerations.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <unknwn.h>

#include <atomic>
#include <cstdint>
#include <memory>
#include <new>

#include "iasiodrv.h"

namespace {

// The SDK's integer is a `long` before version 2.3.5.
using Int = decltype(ASIOBufferInfo::channelNum);

// Read in `Asio::check` of shim.rs.
enum Outcome : int32_t { DONE = 0, NOT_PRESENT = 1, FAILED = 2 };

// Read in `Asio::sample_format` of shim.rs.
enum Sample : int32_t { OTHER = 0, F32 = 1, I32 = 2, I24 = 3, I24_IN_32 = 4, I16 = 5 };

// Read in `plughost_asio_notice` of stream.rs.
enum Notice : int32_t { RESET = 0, LATENCIES = 1, LOST = 2 };

}  // namespace

// `half` is the half of each buffer to read and fill, and `position` the frame it begins at, or -1.
extern "C" void plughost_asio_switch(int32_t half, int64_t position);
extern "C" void plughost_asio_notice(int32_t notice);
extern "C" void plughost_asio_rate(double rate);

// A channel in `plughost_asio_create`: `Buffer` in shim.rs.
struct PlughostAsioBuffer {
    int32_t input;
    int32_t channel;
    void* halves[2];
};

namespace {

// A driver's calls name neither the driver nor the stream, so both are the process's one.
std::atomic<IASIO*> current{nullptr};
// Whether the driver wants to hear of each half that is filled.
std::atomic<bool> tells_ready{false};

int64_t whole(const ASIOSamples& samples) {
    const uint64_t position = (static_cast<uint64_t>(samples.hi) << 32) | static_cast<uint32_t>(samples.lo);
    return position > INT64_MAX ? -1 : static_cast<int64_t>(position);
}

void switched(Int half, int64_t position) {
    plughost_asio_switch(static_cast<int32_t>(half), position);
    IASIO* driver = current.load();
    if (driver && tells_ready.load()) driver->outputReady();
}

void buffer_switch(Int half, ASIOBool) {
    ASIOSamples position{};
    ASIOTimeStamp time{};
    IASIO* driver = current.load();
    const bool told = driver && driver->getSamplePosition(&position, &time) == ASE_OK;
    switched(half, told ? whole(position) : -1);
}

ASIOTime* buffer_switch_time_info(ASIOTime* time, Int half, ASIOBool) {
    const bool told = time && (time->timeInfo.flags & kSamplePositionValid);
    switched(half, told ? whole(time->timeInfo.samplePosition) : -1);
    return nullptr;
}

void rate_changed(ASIOSampleRate rate) { plughost_asio_rate(rate); }

Int message(Int selector, Int value, void*, double*) {
    switch (selector) {
        case kAsioSelectorSupported:
            switch (value) {
                case kAsioEngineVersion:
                case kAsioResetRequest:
                case kAsioBufferSizeChange:
                case kAsioResyncRequest:
                case kAsioLatenciesChanged:
                case kAsioSupportsTimeInfo:
                case kAsioOverload:
                    return 1;
                default:
                    return 0;
            }
        case kAsioEngineVersion:
            return 2;
        case kAsioSupportsTimeInfo:
            return 1;
        // A driver whose change of size is taken sends no request for a reset, which it needs.
        case kAsioBufferSizeChange:
        case kAsioResetRequest:
            plughost_asio_notice(RESET);
            return 1;
        case kAsioLatenciesChanged:
            plughost_asio_notice(LATENCIES);
            return 1;
        case kAsioResyncRequest:
        case kAsioOverload:
            plughost_asio_notice(LOST);
            return 1;
        default:
            return 0;
    }
}

// Some drivers keep the pointer rather than what it points to.
ASIOCallbacks callbacks{buffer_switch, rate_changed, message, buffer_switch_time_info};

}  // namespace

extern "C" {

int32_t plughost_asio_load(const GUID* clsid, IASIO** driver) {
    // Drivers have no interface ID of their own: the class's stands for it.
    return CoCreateInstance(*clsid, nullptr, CLSCTX_INPROC_SERVER, *clsid, reinterpret_cast<void**>(driver));
}

void plughost_asio_release(IASIO* driver) { driver->Release(); }

int32_t plughost_asio_init(IASIO* driver, void* window) { return driver->init(window) != ASIOFalse; }

void plughost_asio_message(IASIO* driver, char* text) { driver->getErrorMessage(text); }

int32_t plughost_asio_outcome(int32_t code) {
    return code == ASE_OK ? DONE : code == ASE_NotPresent ? NOT_PRESENT : FAILED;
}

int32_t plughost_asio_channels(IASIO* driver, int32_t* inputs, int32_t* outputs) {
    Int in = 0, out = 0;
    const ASIOError code = driver->getChannels(&in, &out);
    *inputs = in;
    *outputs = out;
    return code;
}

int32_t plughost_asio_sizes(IASIO* driver, int32_t* least, int32_t* most, int32_t* preferred, int32_t* step) {
    Int a = 0, b = 0, c = 0, d = 0;
    const ASIOError code = driver->getBufferSize(&a, &b, &c, &d);
    *least = a;
    *most = b;
    *preferred = c;
    *step = d;
    return code;
}

int32_t plughost_asio_latencies(IASIO* driver, int32_t* input, int32_t* output) {
    Int in = 0, out = 0;
    const ASIOError code = driver->getLatencies(&in, &out);
    *input = in;
    *output = out;
    return code;
}

int32_t plughost_asio_can_rate(IASIO* driver, double rate) { return driver->canSampleRate(rate); }

int32_t plughost_asio_set_rate(IASIO* driver, double rate) { return driver->setSampleRate(rate); }

int32_t plughost_asio_get_rate(IASIO* driver, double* rate) { return driver->getSampleRate(rate); }

int32_t plughost_asio_sample(IASIO* driver, int32_t input, int32_t channel, int32_t* sample) {
    ASIOChannelInfo info{};
    info.channel = channel;
    info.isInput = input ? ASIOTrue : ASIOFalse;
    const ASIOError code = driver->getChannelInfo(&info);
    switch (info.type) {
        case ASIOSTFloat32LSB: *sample = F32; break;
        case ASIOSTInt32LSB: *sample = I32; break;
        case ASIOSTInt24LSB: *sample = I24; break;
        case ASIOSTInt32LSB24: *sample = I24_IN_32; break;
        case ASIOSTInt16LSB: *sample = I16; break;
        default: *sample = OTHER; break;
    }
    return code;
}

int32_t plughost_asio_create(IASIO* driver, PlughostAsioBuffer* buffers, int32_t count, int32_t frames) {
    const std::unique_ptr<ASIOBufferInfo[]> infos(new (std::nothrow) ASIOBufferInfo[count]());
    if (!infos) return ASE_NoMemory;
    for (int32_t i = 0; i < count; i++) {
        infos[i].isInput = buffers[i].input ? ASIOTrue : ASIOFalse;
        infos[i].channelNum = buffers[i].channel;
    }
    tells_ready = false;
    current = driver;
    const ASIOError code = driver->createBuffers(infos.get(), count, frames, &callbacks);
    if (code != ASE_OK) current = nullptr;
    for (int32_t i = 0; i < count; i++) {
        buffers[i].halves[0] = infos[i].buffers[0];
        buffers[i].halves[1] = infos[i].buffers[1];
    }
    return code;
}

void plughost_asio_try_ready(IASIO* driver) { tells_ready = driver->outputReady() == ASE_OK; }

int32_t plughost_asio_start(IASIO* driver) { return driver->start(); }

void plughost_asio_stop(IASIO* driver) { driver->stop(); }

void plughost_asio_dispose(IASIO* driver) {
    driver->disposeBuffers();
    current = nullptr;
    tells_ready = false;
}

}  // extern "C"
