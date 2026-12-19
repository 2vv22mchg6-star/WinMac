import SwiftUI

// MARK: - Hardware detection

/// The Mac the launcher runs on, used to match community presets.
enum MacHardware {
    /// The full chip name macOS reports, e.g. "Apple M1 Max".
    static let chip: String = {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/sysctl")
        process.arguments = ["-n", "machdep.cpu.brand_string"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        guard (try? process.run()) != nil else { return "" }
        process.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }()

    /// The chip name without the "Apple " prefix, e.g. "M1 Max".
    static var chipName: String {
        chip.replacingOccurrences(of: "Apple ", with: "")
    }

    /// The chip family, e.g. "M1", derived from the chip name.
    static var family: String {
        if let range = chipName.range(of: #"M[0-9]+"#, options: .regularExpression) {
            return String(chipName[range])
        }
        return chipName
    }

    /// Apple GPU family number: M1 = 7, M2 = 8, M3/M4 = 9, M5 = 10.
    static var familyNumber: Int? {
        switch family {
        case "M1": return 7
        case "M2": return 8
        case "M3", "M4": return 9
        case "M5": return 10
        default: return nil
        }
    }

    /// Installed memory in whole gigabytes, matching what the Play page shows.
    static var ramGB: Int { Int(ProcessInfo.processInfo.physicalMemory >> 30) }
}

// MARK: - Community set model

/// A settings set shared by the community, hardcoded here. Add a new entry to
/// `communitySets` to publish another set.
struct CommunitySet: Identifiable {
    let id: String
    let name: String
    let author: String
    let note: String
    /// Chip or family names the set was measured on, e.g. "M1" or "M1 Max". Empty means any Mac.
    let chips: [String]
    /// Memory capacities in GB the set applies to. Empty means any amount.
    let ramGB: [Int]
    /// The one-line, space-separated WINMAC_* switches to paste in front of a launcher.
    let blob: String

    var hardwareTags: [String] { chips.isEmpty ? ["All Macs"] : chips }
    var ramTags: [String] { ramGB.isEmpty ? ["Any RAM"] : ramGB.map { "\($0) GB" } }

    /// Whether this set applies to a Mac with the given chip, family and memory.
    func matches(chip: String, family: String, ram: Int) -> Bool {
        let chipOK = chips.isEmpty || chips.contains { $0 == chip || $0 == family }
        let ramOK = ramGB.isEmpty || ramGB.contains(ram)
        return chipOK && ramOK
    }
}

private func blob(_ pairs: [String]) -> String { pairs.joined(separator: " ") }

let communitySets: [CommunitySet] = [
    CommunitySet(
        id: "m1-max-32gb-balanced",
        name: "Balanced 1080p, no rays",
        author: "Community",
        note: "Measured on an M1 Max with 32 GB. Fill lighting (RAYS=0), FSR 4 Lite temporal upscaling at 1920 × 1080, frame generation off, native Metal backend.",
        chips: ["M1 Max"],
        ramGB: [32],
        blob: blob([
            "RAYS='0'",
            "WINMAC_APU_ASYNC='1'",
            "WINMAC_AUDIO_CUSHION_MS='20'",
            "WINMAC_AUDIO_DIAG='0'",
            "WINMAC_AUDIO_PRIORITY='1'",
            "WINMAC_AUDIO_STEADY='1'",
            "WINMAC_CROWD_DENSITY='0.2'",
            "WINMAC_DEPTH_OF_FIELD='0'",
            "WINMAC_DRAW_SCALE='0.5'",
            "WINMAC_DSP_ASYNC='1'",
            "WINMAC_DSTORAGE_MEMCACHE='1'",
            "WINMAC_DSTORAGE_MEMCACHE_CHECK='1'",
            "WINMAC_DSTORAGE_MEMCACHE_MB='256'",
            "WINMAC_DSTORAGE_MEMCACHE_ZLIB='1'",
            "WINMAC_DSTORAGE_MEMCACHE_ZLIB_MB='128'",
            "WINMAC_DSTORAGE_ZLIB='1'",
            "WINMAC_FIDELITYFX_METALFX='temporal'",
            "WINMAC_FSR4='412'",
            "WINMAC_FSR4_MODE='lite'",
            "WINMAC_GPU='metal'",
            "WINMAC_LOW_LATENCY='on'",
            "WINMAC_METALFX_FG_CLEAN='0'",
            "WINMAC_METALFX_FG_SPACING='2'",
            "WINMAC_METALFX_SHARPNESS='0'",
            "WINMAC_METAL_F16_RNE='1'",
            "WINMAC_METAL_FPS_OVERLAY='1'",
            "WINMAC_METAL_INIT_PROBE_RAYS='0'",
            "WINMAC_METAL_NO_APP_NAP='1'",
            "WINMAC_METAL_SINGLE_CLAMP='1'",
            "WINMAC_METAL_TEX_MIP_DROP='1'",
            "WINMAC_NO_HANG_WATCHDOG='1'",
            "WINMAC_OUTPUT='1920x1080'",
            "WINMAC_PREWARM_PIPELINES='0'",
            "WINMAC_SHADOW_26='1'",
            "WINMAC_SPATIAL_QUEUE='0'",
            "WINMAC_TRAFFIC_DENSITY='0.2'",
            "WINMAC_UPSCALER_MODE='55%'",
            "WINMAC_WAIT_FOR_CULL='0'",
            "WINMAC_PROMPTS='playstation'",
        ])
    ),
    CommunitySet(
        id: "16gb-1080p-balanced",
        name: "1080p Balanced",
        author: "Community",
        note: "16 GB base set. Keeps the shader cache, FG_PROJECT=1 and the QOL defaults: 1080p output with balanced upscaling and FSR 4 off.",
        chips: [],
        ramGB: [16],
        blob: blob([
            "WINMAC_SET='16gb'",
            "WINMAC_METAL_GOVERNOR='0'",
            "RAYS='0'",
            "WINMAC_FSR4='0'",
            "WINMAC_UPSCALER_MODE='balanced'",
            "WINMAC_METAL_RETINA='0'",
            "WINMAC_METAL_TEX_MIP_DROP='1'",
            "WINMAC_METAL_F16_RNE='1'",
            "WINMAC_METAL_SINGLE_CLAMP='1'",
            "WINMAC_SHADOW_26='1'",
            "WINMAC_DEPTH_OF_FIELD='0'",
            "WINMAC_CROWD_DENSITY='0.2'",
            "WINMAC_TRAFFIC_DENSITY='0.2'",
            "WINMAC_DRAW_SCALE='0.5'",
            "WINMAC_DSTORAGE_BATCH='1'",
            "WINMAC_AUDIO_CUSHION_MS='20'",
            "WINMAC_METALFX_SHARPNESS='0'",
            "WINMAC_MOUSE_SENS='1.5'",
            "WINMAC_PROMPTS='keyboard'",
            "WINMAC_KEYS=''",
        ])
    ),
    CommunitySet(
        id: "16gb-720p-max-fps",
        name: "720p Max FPS",
        author: "Community",
        note: "16 GB base set. 720p output with quality upscaling and frame-generation projection off for the biggest GPU and heat drop on a 10-core fanless Air.",
        chips: [],
        ramGB: [16],
        blob: blob([
            "WINMAC_SET='16gb'",
            "WINMAC_METAL_GOVERNOR='0'",
            "RAYS='0'",
            "WINMAC_FSR4='0'",
            "WINMAC_OUTPUT='1280x720'",
            "WINMAC_UPSCALER_MODE='quality'",
            "WINMAC_METALFX_FG_PROJECT='0'",
            "WINMAC_METAL_RETINA='0'",
            "WINMAC_METAL_TEX_MIP_DROP='1'",
            "WINMAC_METAL_F16_RNE='1'",
            "WINMAC_METAL_SINGLE_CLAMP='1'",
            "WINMAC_SHADOW_26='1'",
            "WINMAC_DEPTH_OF_FIELD='0'",
            "WINMAC_CROWD_DENSITY='0.2'",
            "WINMAC_TRAFFIC_DENSITY='0.2'",
            "WINMAC_DRAW_SCALE='0.5'",
            "WINMAC_DSTORAGE_BATCH='1'",
            "WINMAC_AUDIO_CUSHION_MS='20'",
            "WINMAC_METALFX_SHARPNESS='0'",
            "WINMAC_MOUSE_SENS='1.5'",
            "WINMAC_PROMPTS='keyboard'",
            "WINMAC_KEYS=''",
        ])
    ),
]

// MARK: - View

struct CommunityPresets: View {
    @State private var onlyThisMac = false
    @State private var hardwareFilter: String? = nil
    @State private var ramFilter: Int? = nil
    @State private var copiedID: String? = nil

    private var chip: String { MacHardware.chipName }
    private var family: String { MacHardware.family }
    private var ram: Int { MacHardware.ramGB }

    private var hardwareChoices: [String] {
        var seen = Set<String>()
        for set in communitySets { seen.formUnion(set.chips) }
        return seen.sorted()
    }

    private var ramChoices: [Int] {
        var seen = Set<Int>()
        for set in communitySets { seen.formUnion(set.ramGB) }
        return seen.sorted()
    }

    private var filtered: [CommunitySet] {
        communitySets.filter { set in
            if onlyThisMac { return set.matches(chip: chip, family: family, ram: ram) }
            let chipOK = hardwareFilter == nil || set.chips.isEmpty || set.chips.contains(hardwareFilter!)
            let ramOK = ramFilter == nil || set.ramGB.isEmpty || set.ramGB.contains(ramFilter!)
            return chipOK && ramOK
        }
    }

    var body: some View {
        Group {
            sectionHeading("Settings sets by the community")
            Panel {
                HStack {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(MacHardware.chip.isEmpty ? "Unknown Mac" : MacHardware.chip).font(.headline)
                        Text("\(ram) GB · Apple GPU family \(MacHardware.familyNumber.map(String.init) ?? "unknown")")
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    Toggle("Only sets for this Mac", isOn: $onlyThisMac).toggleStyle(.switch)
                }
                Text("Paste a copied line in front of a launcher such as tools/macos/repro-native.sh, or add the switches one by one under Advanced.")
                    .font(.callout).foregroundStyle(.secondary)
                if !onlyThisMac {
                    Divider()
                    HStack(spacing: 16) {
                        Menu {
                            Button("Any Mac") { hardwareFilter = nil }
                            ForEach(hardwareChoices, id: \.self) { choice in
                                Button(choice) { hardwareFilter = choice }
                            }
                        } label: {
                            Label(hardwareFilter ?? "Any Mac", systemImage: "cpu")
                        }.fixedSize()
                        Menu {
                            Button("Any RAM") { ramFilter = nil }
                            ForEach(ramChoices, id: \.self) { gb in
                                Button("\(gb) GB") { ramFilter = gb }
                            }
                        } label: {
                            Label(ramFilter.map { "\($0) GB" } ?? "Any RAM", systemImage: "memorychip")
                        }.fixedSize()
                        Spacer()
                    }
                }
            }
            if filtered.isEmpty {
                Panel {
                    Text(onlyThisMac
                         ? "No community sets match this Mac yet. Turn off “Only sets for this Mac” to browse everything."
                         : "No community sets match these filters.")
                        .foregroundStyle(.secondary)
                }
            } else {
                ForEach(filtered) { set in
                    card(set)
                }
            }
        }
    }

    private func card(_ set: CommunitySet) -> some View {
        Panel {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text(set.name).font(.title3.bold())
                    if !set.author.isEmpty {
                        Text("shared by " + set.author).font(.callout).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                Button(copiedID == set.id ? "Copied" : "Copy settings") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(set.blob, forType: .string)
                    copiedID = set.id
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
                        if copiedID == set.id { copiedID = nil }
                    }
                }.buttonStyle(.bordered)
            }
            HStack(spacing: 6) {
                ForEach(set.hardwareTags, id: \.self) { tag in
                    pill(tag, color: mint)
                }
                ForEach(set.ramTags, id: \.self) { tag in
                    pill(tag, color: .orange)
                }
            }
            Text(set.blob)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
                .background(ink.opacity(0.55), in: RoundedRectangle(cornerRadius: 8))
            if !set.note.isEmpty {
                Text(set.note)
                    .font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func pill(_ text: String, color: Color) -> some View {
        Text(text).font(.caption.bold())
            .padding(.horizontal, 9).padding(.vertical, 4)
            .foregroundStyle(color)
            .background(color.opacity(0.15), in: Capsule())
            .overlay(Capsule().stroke(color.opacity(0.4)))
    }

    private func sectionHeading(_ text: String) -> some View {
        Text(text.uppercased()).font(.caption.bold()).tracking(1.6)
            .foregroundStyle(.secondary).padding(.top, 5)
    }
}
