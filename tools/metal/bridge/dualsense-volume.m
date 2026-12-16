// Single-use USB volume guard. Only the parent holds the write end of stdin.
// A controller with a hard mute, headphones, ambiguous identity, or a system
// output role must never be raised. Never override a subsequent user change.
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
#include <poll.h>
#include <stdatomic.h>
#include <signal.h>
#include <sys/stat.h>
#include <unistd.h>
#include "dualsense-endpoint.h"
#include "dualsense-usb-mode.h"

static const Float32 temporary_db = -12.f;
static volatile sig_atomic_t stop;
static bool clear_jack;
static double last_report;

static void finish(int sig) { stop = 1; }

static void input_report(void *ctx, IOReturn result, void *sender, IOHIDReportType type,
                         uint32_t report, uint8_t *bytes, CFIndex length)
{
    if (type != kIOHIDReportTypeInput || report != 1) return;
    clear_jack = !result && no_headphones(bytes, length);
    last_report = CACurrentMediaTime();
}

static bool parent_active(void)
{
    struct pollfd owner = { STDIN_FILENO, POLLIN, 0 };
    return !stop && getppid() != 1 && poll(&owner, 1, 0) == 0;
}

static bool isolated(AudioDeviceID id)
{
    AudioDeviceID other;
    for (NSNumber *key in @[@(kAudioHardwarePropertyDefaultOutputDevice),
                             @(kAudioHardwarePropertyDefaultSystemOutputDevice)]) {
        if (!audio_property(kAudioObjectSystemObject, key.unsignedIntValue, kAudioObjectPropertyScopeGlobal,
                            &other, sizeof(other)) || !other || other == id) return false;
    }
    return true;
}

static bool same_pad(AudioDeviceID id, NSString *uid)
{
    return id && uid.length && [uid isEqualToString:output_uid(id)] && usb_matches(id, false);
}

static bool set_db(AudioDeviceID id, Float32 db)
{
    AudioObjectPropertyAddress property = { kAudioDevicePropertyVolumeDecibels, kAudioDevicePropertyScopeOutput,
                                            kAudioObjectPropertyElementMain };
    Boolean writable = false;
    return !AudioObjectIsPropertySettable(id, &property, &writable) && writable &&
        !AudioObjectSetPropertyData(id, &property, 0, NULL, sizeof(db), &db);
}

static bool read_db(AudioDeviceID id, Float32 *db)
{
    return audio_property(id, kAudioDevicePropertyVolumeDecibels, kAudioDevicePropertyScopeOutput,
                          db, sizeof(*db)) && isfinite(*db);
}

static bool ready(AudioDeviceID id, NSString *uid)
{
    return clear_jack && CACurrentMediaTime() - last_report < .25 &&
        usb_find(false) == id && same_pad(id, uid) && isolated(id);
}

static bool live_output(AudioDeviceID id, NSString *uid, Float32 *level)
{
    UInt32 alive = 0;
    return same_pad(id, uid) &&
        audio_property(id, kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal,
                       &alive, sizeof(alive)) && alive && read_db(id, level);
}

// Core Audio can briefly retain the old device after the USB cable comes
// out. Confirm that the wired gamepad is still enumerated as well.
#ifndef WM_VOLUME_TEST
static bool wired_gamepad_present(void)
{
    IOHIDDeviceRef hid = wired_pad();
    if (!hid) return false;
    CFRelease(hid);
    return true;
}
#endif

// On unplug, give the same UID a bounded opportunity to return. Core Audio
// may assign it a new numeric ID. Never transfer a saved level by name.
static bool restore(NSString *uid, Float32 original)
{
    double deadline = CACurrentMediaTime() + 90;
    do {
        @autoreleasepool {
            AudioDeviceID id = usb_find(false);
            Float32 current;
            if (live_output(id, uid, &current)) {
                bool restored = fabsf(current - original) < .1f;
                if (!restored && fabsf(current - temporary_db) >= .1f) {
                    fprintf(stderr, "DualSense volume changed externally, leaving it alone\n");
                    return true;
                }
                if (restored || (isolated(id) && set_db(id, original))) {
                    // An unplugging endpoint can acknowledge a write from its
                    // cache. Let device removal settle before accepting it.
                    usleep(250000);
                    if (wired_gamepad_present() && usb_find(false) == id && live_output(id, uid, &current) &&
                        fabsf(current - original) < .1f) {
                        fprintf(stderr, "DualSense USB output restored to %.2f dB\n", original);
                        return true;
                    }
                }
            }
        }
        usleep(250000);
    } while (CACurrentMediaTime() < deadline);
    fprintf(stderr, "DualSense USB output restoration unverified, original %.2f dB\n", original);
    return false;
}

// A reconnected device may have different Core Audio IDs in the game
// and this newly spawned process. Only the UID crosses that boundary.
// Wait here, off the game's main queue, for both USB interfaces to settle.
static AudioDeviceID resolve_output(NSString *uid, double deadline)
{
    while (parent_active() && CACurrentMediaTime() < deadline) {
        @autoreleasepool {
            AudioDeviceID id = usb_find(false);
            Float32 db;
            if (last_report && !clear_jack) break;
            if (last_report && CACurrentMediaTime() - last_report < .25 &&
                live_output(id, uid, &db) && isolated(id)) return id;
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, .025, false);
        }
    }
    return 0;
}

static int guard_volume(AudioDeviceID id, NSString *uid)
{
    Float32 original, current;
    if (!ready(id, uid) || output_level(id, &original) != OutputFloor ||
        !parent_active() || !set_db(id, temporary_db)) {
        fprintf(stderr, "DualSense temporary USB volume skipped, safety check or level change failed\n");
        return 1;
    }
    bool applied = false;
    for (int n = 0; n < 20; ++n) {
        usleep(10000);
        if (live_output(id, uid, &current) && fabsf(current - temporary_db) < .1f) {
            applied = true;
            fprintf(stderr, "DualSense temporary USB output verified at %.2f dB\n", current);
            break;
        }
    }
    if (!applied) fprintf(stderr, "DualSense temporary USB volume could not be verified\n");
    while (applied && parent_active()) {
        @autoreleasepool {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, .1, false);
            if (!ready(id, uid) || output_level(id, &current) != OutputAudible ||
                fabsf(current - temporary_db) >= .1f) break;
        }
    }
    return restore(uid, original) && applied ? 0 : 1;
}

#ifndef WM_VOLUME_TEST
int main(int argc, char **argv)
{
    @autoreleasepool {
        struct stat st;
        if (argc != 3 || fstat(STDIN_FILENO, &st) || !S_ISFIFO(st.st_mode)) return 1;
        signal(SIGTERM, finish);
        signal(SIGINT, finish);
        signal(SIGHUP, finish);
        AudioDeviceID requested = (AudioDeviceID)strtoul(argv[1], NULL, 10);
        NSString *uid = [NSString stringWithUTF8String:argv[2]];
        if (!requested || !uid.length) return 1;
        double deadline = CACurrentMediaTime() + 2;
        IOHIDDeviceRef hid = NULL;
        while (parent_active() && CACurrentMediaTime() < deadline) {
            hid = wired_pad();
            if (hid && !IOHIDDeviceOpen(hid, kIOHIDOptionsTypeNone)) break;
            if (hid) CFRelease(hid);
            hid = NULL;
            usleep(50000);
        }
        if (!hid) {
            fprintf(stderr, "DualSense temporary USB volume skipped, no unique wired gamepad available\n");
            return 1;
        }
        uint8_t bytes[128];
        IOHIDDeviceRegisterInputReportCallback(hid, bytes, sizeof(bytes), input_report, NULL);
        IOHIDDeviceScheduleWithRunLoop(hid, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        AudioDeviceID id = resolve_output(uid, deadline);
        if (!id) fprintf(stderr, "DualSense temporary USB volume skipped, no verified isolated output or clear jack\n");
        else if (id != requested) fprintf(stderr, "DualSense USB output reacquired by UID after device ID change\n");
        int rc = id ? guard_volume(id, uid) : 1;
        IOHIDDeviceUnscheduleFromRunLoop(hid, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        IOHIDDeviceClose(hid, kIOHIDOptionsTypeNone);
        CFRelease(hid);
        return rc;
    }
}
#endif
