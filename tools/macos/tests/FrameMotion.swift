// Run from the repository root with swift tools/macos/tests/FrameMotion.swift.
// Compile the actual embedded Metal source. The bottom corners model a
// sentinel and a valid road pixel next to a faster foreground object.
import Foundation
import Metal

let bridge = try String(contentsOfFile: "tools/macos/metal-bridge.sh", encoding: .utf8)
let start = bridge.range(
  of: "static id<MTLComputePipelineState> mfx_fg_snap_pipeline(int depth_is_r32f)\n{")!
let lines = bridge[start.upperBound...].components(separatedBy: "NSError *err")[0]
let source = try lines.components(separatedBy: "\n").compactMap { line -> String? in
  let literal = line.trimmingCharacters(in: .whitespaces)
  guard literal.hasPrefix("@\"") else { return nil }
  return try JSONDecoder().decode(
    String.self, from: Data(literal.dropFirst().dropLast(literal.hasSuffix(";") ? 1 : 0).utf8))
}.joined()
guard let d = MTLCreateSystemDefaultDevice() else { fatalError("Metal device required") }
let library = try d.makeLibrary(source: source, options: nil)
let q = d.makeCommandQueue()!
func texture(_ f: MTLPixelFormat) -> MTLTexture {
  let desc = MTLTextureDescriptor.texture2DDescriptor(
    pixelFormat: f, width: 4, height: 4, mipmapped: false)
  desc.usage = [.shaderRead, .shaderWrite]
  desc.storageMode = .shared
  return d.makeTexture(descriptor: desc)!
}
let textures = [texture(.r32Float), texture(.rg32Float), texture(.r32Float), texture(.rg32Float)]
let region = MTLRegionMake2D(0, 0, 4, 4)
let p = try d.makeComputePipelineState(function: library.makeFunction(name: "fg_snap_r32f_mv")!)
func snapshot(_ depth: [Float], _ mv: [Float], _ rev: UInt32, _ mode: UInt32, group: Int = 4) -> [Float] {
  textures[0].replace(region: region, mipmapLevel: 0, withBytes: depth, bytesPerRow: 16)
  textures[1].replace(region: region, mipmapLevel: 0, withBytes: mv, bytesPerRow: 32)
  let cb = q.makeCommandBuffer()!
  let enc = cb.makeComputeCommandEncoder()!
  enc.setComputePipelineState(p)
  for (i, t) in textures.enumerated() { enc.setTexture(t, index: i) }
  let args: [UInt32] = [4, 4, Float(1).bitPattern, Float(1).bitPattern, rev, mode]
  enc.setBytes(args, length: 24, index: 0)
  enc.dispatchThreads(MTLSizeMake(4, 4, 1), threadsPerThreadgroup: MTLSizeMake(group, group, 1))
  enc.endEncoding()
  cb.commit()
  cb.waitUntilCompleted()
  precondition(cb.status == .completed)
  var out = [Float](repeating: 0, count: 32)
  textures[3].getBytes(&out, bytesPerRow: 32, from: region, mipmapLevel: 0)
  return out
}

for rev: UInt32 in [0, 1] {
  var depth = [Float](repeating: 0.5, count: 16)
  depth[10] = rev == 1 ? 0.9 : 0.1
  var mv = [Float](repeating: 1, count: 32)
  mv[20] = 3
  mv[24] = -10000
  for mode: UInt32 in [0, 1, 2] {
    let out = snapshot(depth, mv, rev, mode)
    print(rev, mode, out[24], out[30])
    precondition(out[24] == (mode == 0 ? -10000 : 3))
    precondition(out[30] == (mode == 1 ? 3 : 1))
  }

  // The nearest pixel has invalid motion. The next two depths tie, so the
  // first valid vector in scan order must win for both search orders.
  var patch = [Float](repeating: -10000, count: 32)
  depth[0] = rev == 1 ? 1 : 0
  depth[11] = depth[10]
  patch[20] = 2
  patch[21] = 0
  patch[22] = 3
  patch[23] = 0
  // A 2x2 group at the origin is entirely invalid. A 4x4 group is mixed.
  let mixed = snapshot(depth, patch, rev, 2)
  let solid = snapshot(depth, patch, rev, 2, group: 2)
  precondition(mixed == solid && mixed[0] == 2 && mixed[22] == 3)
  patch[20] = -10000
  patch[22] = -10000
  precondition(snapshot(depth, patch, rev, 2).allSatisfy { $0 == 0 })
}

// Decode the same C string literals as the bridge build.
func embedded(_ from: String, _ to: String) throws -> String {
  let body = bridge.components(separatedBy: from)[1].components(separatedBy: to)[0]
  return try body.split(separator: "\n").compactMap { line -> String? in
    guard let first = line.firstIndex(of: "\""), let last = line.lastIndex(of: "\""), first < last
    else { return nil }
    return try JSONDecoder().decode(String.self, from: Data(line[first...last].utf8))
  }.joined()
}

let present = try d.makeLibrary(
  source: embedded(
    "static NSString *const PRESENT_SOURCE = @", "    \"fragment float4 overlay_fragment"),
  options: nil)
let desc = MTLRenderPipelineDescriptor()
desc.vertexFunction = present.makeFunction(name: "present_vertex")
desc.fragmentFunction = present.makeFunction(name: "fg_guard_fragment")
desc.colorAttachments[0].pixelFormat = .bgra8Unorm
let guardState = try d.makeRenderPipelineState(descriptor: desc)
let td = MTLTextureDescriptor.texture2DDescriptor(
  pixelFormat: .bgra8Unorm, width: 4, height: 4, mipmapped: false)
td.storageMode = .shared
td.usage = [.shaderRead, .renderTarget]
let planes = (0...3).map { _ in d.makeTexture(descriptor: td)! }
// Columns exercise an echo, genuine motion, a bright marking and stable color.
let values: [[UInt8]] = [[175, 130, 250, 42], [90, 10, 80, 42], [94, 240, 85, 42]]
for (i, row) in values.enumerated() {
  let pixels = (0..<64).map { row[($0 / 4) % 4] }
  planes[i].replace(region: region, mipmapLevel: 0, withBytes: pixels, bytesPerRow: 16)
}
for var linear: UInt32 in [0, 1] {
  let cb = q.makeCommandBuffer()!
  let pass = MTLRenderPassDescriptor()
  pass.colorAttachments[0].texture = planes[3]
  pass.colorAttachments[0].storeAction = .store
  let enc = cb.makeRenderCommandEncoder(descriptor: pass)!
  enc.setRenderPipelineState(guardState)
  for j in 0..<3 { enc.setFragmentTexture(planes[j], index: j) }
  enc.setFragmentBytes(&linear, length: 4, index: 0)
  enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
  enc.endEncoding()
  cb.commit()
  cb.waitUntilCompleted()
  precondition(cb.status == .completed)
  var out = [UInt8](repeating: 0, count: 64)
  planes[3].getBytes(&out, bytesPerRow: 16, from: region, mipmapLevel: 0)
  precondition([out[0], out[4], out[8], out[12]] == [92, 130, 250, 42])
}
print("Generated frame guard passed")
