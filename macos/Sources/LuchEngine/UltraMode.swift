// Ultra-low latency the AirPlay way: the Mac draws its desktop at exactly the receiver's mode (a virtual screen it
// mirrors onto), so nothing is scaled or converted on either side. Which of the receiver's modes, the person says
// once per TV.
// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation

public enum UltraPriority: String, CaseIterable {
    /// The most pixels the TV shows and decodes, at its fastest rate for that size.
    case quality
    /// The size nearest this Mac's own panel, at the TV's fastest rate for it.
    case likeMac = "mac"
    /// 1080p (or the nearest) at the fastest rate the TV has: 60, 120, 240.
    case speed

    public var label: String {
        switch self {
        case .quality: return "Quality: the TV's sharpest picture"
        case .likeMac: return "Like this Mac: the nearest size to its screen"
        case .speed: return "Speed: 1080p at the TV's highest refresh rate"
        }
    }
}

public enum UltraMode {
    /// The screen for a phone or tablet that says its density: a desktop in points the size of the phone's own dp
    /// (1080x2404 at 2.4375: 986x443 points), drawn Retina-like at twice that in pixels and scaled up a little by
    /// the phone; on its side unless `portrait`. Nil for a TV, or a receiver that does not say.
    public static func handheld(caps: ReceiverCaps, portrait: Bool) -> DisplayMode? {
        guard caps.deviceType == "phone" || caps.deviceType == "tablet", caps.density >= 1,
              caps.renderWidth > 0, caps.renderHeight > 0 else { return nil }
        func even(_ v: Double) -> Int { Int((v / caps.density).rounded()) * 2 }
        let long = even(Double(max(caps.renderWidth, caps.renderHeight)))
        let short = even(Double(min(caps.renderWidth, caps.renderHeight)))
        let hz = max(60, caps.maxRefreshRate)
        return portrait ? DisplayMode(width: short, height: long, hz: hz) : DisplayMode(width: long, height: short, hz: hz)
    }

    /// The mode to draw at: one of the TV's own (a mode it does not list would be scaled again), within what its
    /// decoder takes; `macPixelWidth` is this Mac's panel. Without a list, the TV's current mode.
    /// A phone lists its modes upright (1344x2992) and says how it is turned only in `current`, where its own
    /// screens may hold it upright too: every mode is taken on its side, and `portrait` (the receiver's picture
    /// turned upright, as it last said) turns the one chosen.
    public static func choose(_ priority: UltraPriority, caps: ReceiverCaps, macPixelWidth: Int,
                              portrait: Bool = false) -> DisplayMode? {
        pick(priority, caps: caps, macPixelWidth: macPixelWidth).map { m in
            portrait ? DisplayMode(width: m.height, height: m.width, hz: m.hz) : m
        }
    }

    private static func pick(_ priority: UltraPriority, caps: ReceiverCaps, macPixelWidth: Int) -> DisplayMode? {
        let maxW = caps.video.values.map { max($0.maxWidth, $0.maxHeight) }.max() ?? 0
        let maxH = caps.video.values.map { min($0.maxWidth, $0.maxHeight) }.max() ?? 0
        // The panel's modes and the one Android draws in now (a 4K projector often lists only 3840x2160 and draws its
        // UI at 1920x1080, which it scales by exactly two), each on its side.
        var all: [DisplayMode] = []
        var listed = caps.displayModes
        if caps.renderWidth > 0, caps.renderHeight > 0 {
            listed.append(DisplayMode(width: caps.renderWidth, height: caps.renderHeight, hz: max(30, caps.refreshRate)))
        }
        for m in listed {
            let wide = DisplayMode(width: max(m.width, m.height), height: min(m.width, m.height), hz: m.hz)
            if !all.contains(wide) { all.append(wide) }
        }
        let modes = all.filter { m in
            (maxW == 0 || m.width <= maxW) && (maxH == 0 || m.height <= maxH) && m.width >= 1280
        }
        guard !modes.isEmpty else { return nil }
        // Of one size the fastest rate; then the size by priority.
        func fastest(_ ms: [DisplayMode]) -> DisplayMode? { ms.max { $0.hz < $1.hz } }
        switch priority {
        case .quality:
            let most = modes.map { $0.width * $0.height }.max()!
            return fastest(modes.filter { $0.width * $0.height == most })
        case .likeMac:
            let near = modes.map { abs($0.width - macPixelWidth) }.min()!
            return fastest(modes.filter { abs($0.width - macPixelWidth) == near })
        case .speed:
            let near = modes.map { abs($0.height - 1080) }.min()!
            return fastest(modes.filter { abs($0.height - 1080) == near })
        }
    }
}
