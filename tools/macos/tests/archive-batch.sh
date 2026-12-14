#!/bin/sh
# Drive the bridge's two save triggers deterministically with a tiny compute kernel.
set -eu
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d "${TMPDIR:-/tmp}/winmac-archive.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
{
    cat <<'C'
#import <Metal/Metal.h>
#include <assert.h>
#include <stdatomic.h>
#include <pthread.h>
#include <unistd.h>
typedef unsigned long long u64;
static id<MTLDevice> device;
static NSString *archive_root;
static dispatch_block_t deadline, immediate;
static void schedule(dispatch_time_t when, dispatch_queue_t queue, dispatch_block_t block)
{
    if (when == DISPATCH_TIME_NOW) immediate = block;
    else deadline = block;
}
#define dispatch_after schedule
C
    sed -n '/^static id<MTLBinaryArchive> archive_batch;/,/^static _Atomic u64 archive_hits/p
            /^#define ARCHIVE_BATCH/p
            /^static void save_archive(int /,/^}/p
            /^static void mark_archive_dirty(void)/,/^}/p' tools/macos/metal-bridge.sh
    cat <<'C'
int main(int argc, char **argv) {
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        assert(device);
        archive_root = @(argv[1]);
        archive_batch = [device newBinaryArchiveWithDescriptor:[MTLBinaryArchiveDescriptor new] error:nil];
        archive_lookup = @[archive_batch];
        archive_save_queue = dispatch_get_main_queue();
        id<MTLLibrary> library = [device newLibraryWithSource:@"kernel void basic() {}" options:nil error:nil];
        MTLComputePipelineDescriptor *desc = [MTLComputePipelineDescriptor new];
        desc.computeFunction = [library newFunctionWithName:@"basic"];
        assert([archive_batch addComputePipelineFunctionsWithDescriptor:desc error:nil]);
        for (int i = 1; i < ARCHIVE_BATCH; ++i) mark_archive_dirty();
        assert(deadline && !immediate);
        dispatch_block_t old = deadline;
        mark_archive_dirty();
        assert(immediate);
        immediate();
        assert(archive_generation == 1 && !archive_batch_count);
        assert([archive_batch addComputePipelineFunctionsWithDescriptor:desc error:nil]);
        mark_archive_dirty();
        old();
        assert(archive_generation == 1 && archive_batch_count == 1);
        deadline();
        assert(atomic_load(&archive_saved) == ARCHIVE_BATCH + 1);
        assert(archive_generation == 2 && !archive_batch_count);
    }
}
C
} > "$tmp/check.m"
clang -fobjc-arc -framework Foundation -framework Metal "$tmp/check.m" -o "$tmp/check"
"$tmp/check" "$tmp"
