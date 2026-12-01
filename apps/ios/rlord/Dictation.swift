// On-device dictation (a test build): the microphone through AVAudioEngine,
// 16 kHz mono samples kept in memory, and the bundled Parakeet model
// (RlordDictation) turning them into text. The page starts and stops it
// (`dictate_start`, `dictate_stop`, `dictate_cancel`) and gets `dictation`
// events: `listening` with the text so far, `working` while the last pass
// runs, `done` with the text, `idle` after a cancel, and `error`. The audio
// never leaves the phone and is dropped when the text is made.
//
// The model loads ahead of the first tap (`warm`: the shell calls it when
// the app comes to the front in Voice, or the user switches to Voice),
// then runs one pass over silence. Every event carries its state
// (`model`: cold, loading, ready, failed; `first` while the first load of
// this install runs, which compiles the model for the Neural Engine), and
// `state: "model"` says when it changes. It stays loaded while the app
// runs and is let go on a memory warning (`release`).
//
// Three haptics, only for what the user can't easily see while they speak
// (`Cue`): recording is live (after the microphone started, which can be
// well after the tap), it stopped by itself (at the limit, or the audio
// was taken away: a call, a route change; what was said is kept), and a
// failure ended it. Never for the user's own Done or cancel.

import AVFoundation
import Foundation
import RlordDictation
import UIKit

/// The bundled model's folder (`cargo xtask app model` puts it there).
enum DictationModel {
    static let folder = "dictation/parakeet-tdt-0.6b-v3"

    /// The model's folder in `bundle`, or nil when this build has none.
    static func bundled(_ bundle: Bundle = .main) -> URL? {
        guard let dir = bundle.resourceURL?.appendingPathComponent(folder), Transcriber.complete(dir)
        else { return nil }
        return dir
    }

    /// This install of the app: its bundle's path (new on every install
    /// and update) and build. Core ML's compiled copy of the model lasts
    /// as long as it, so a load under a new key is the slow first one.
    static func install(_ bundle: Bundle = .main) -> String {
        let build = bundle.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? ""
        return "\(bundle.bundlePath)#\(build)"
    }
}

/// A loaded model: the real one, or the tests' and the debug stand-in's.
protocol SpeechModel: Sendable {
    func transcribe(_ samples: [Float]) async throws -> String
}

extension Transcriber: SpeechModel {}

/// Debug builds: dictation's timings, a line each, appended to
/// `Library/Caches/dictation-timings.log` in the app's container (pulled
/// with `xcrun devicectl device copy from … --domain-type
/// appDataContainer`). Seconds since launch, then what happened.
enum Timings {
    static let launch = ContinuousClock.now
    #if DEBUG
    private static let queue = DispatchQueue(label: "rlord.timings")
    static let file: URL? = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first?
        .appendingPathComponent("dictation-timings.log")
    #endif

    static func log(_ line: String) {
        #if DEBUG
        let at = ContinuousClock.now - launch
        let wall = ISO8601DateFormatter.string(
            from: Date(), timeZone: .current, formatOptions: [.withInternetDateTime, .withFractionalSeconds])
        let text = "\(wall) +\(ms(at)) \(line)\n"
        queue.async {
            guard let file, let data = text.data(using: .utf8) else { return }
            if let h = try? FileHandle(forWritingTo: file) {
                _ = try? h.seekToEnd()
                try? h.write(contentsOf: data)
                try? h.close()
            } else {
                try? data.write(to: file)
            }
        }
        #endif
    }

    /// A duration in milliseconds, for the log.
    static func ms(_ d: Duration) -> String {
        let c = d.components
        return String(format: "%.0fms", max(0, Double(c.seconds) * 1000 + Double(c.attoseconds) / 1e15))
    }
}

/// What the tap appends and the passes read, across threads.
final class SampleBuffer: @unchecked Sendable {
    private let lock = NSLock()
    private var samples: [Float] = []
    private var first: ContinuousClock.Instant?

    func append(_ more: [Float]) {
        lock.lock()
        if first == nil, !more.isEmpty { first = .now }
        samples.append(contentsOf: more)
        lock.unlock()
    }

    /// When the first samples came since the last clear (the timings).
    var firstAt: ContinuousClock.Instant? {
        lock.lock()
        defer { lock.unlock() }
        return first
    }

    func snapshot() -> [Float] {
        lock.lock()
        defer { lock.unlock() }
        return samples
    }

    var count: Int {
        lock.lock()
        defer { lock.unlock() }
        return samples.count
    }

    func clear() {
        lock.lock()
        samples = []
        first = nil
        lock.unlock()
    }
}

/// The microphone, as hooks (the tests replace them).
struct Microphone {
    /// Asks for access the first time; whether it is on.
    var permission: @MainActor () async -> Bool
    /// Starts recording into the buffer, as 16 kHz mono samples.
    var start: @MainActor (SampleBuffer) throws -> Void
    var stop: @MainActor () -> Void
    /// After a start: calls back (once, on the main actor) if the audio is
    /// taken away while recording, until `stop`.
    var watch: @MainActor (@escaping @MainActor () -> Void) -> Void = { _ in }

    /// The phone's, through AVAudioEngine.
    @MainActor static func live() -> Microphone {
        let audio = AVAudioEngine()
        let lost = AudioLost()
        return Microphone(
            permission: { await AVAudioApplication.requestRecordPermission() },
            start: { buffer in try startAudio(audio, into: buffer) },
            stop: {
                lost.end()
                audio.inputNode.removeTap(onBus: 0)
                audio.stop()
                try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
            },
            watch: { then in lost.begin(audio, then) })
    }

    @MainActor private static func startAudio(_ audio: AVAudioEngine, into buffer: SampleBuffer) throws {
        let t0 = ContinuousClock.now
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.record, mode: .default)
        // iOS mutes haptics in a record session otherwise (`Cue.recording`).
        try session.setAllowHapticsAndSystemSoundsDuringRecording(true)
        let t1 = ContinuousClock.now
        try session.setActive(true)
        let t2 = ContinuousClock.now
        let input = audio.inputNode
        let from = input.outputFormat(forBus: 0)
        guard let to = AVAudioFormat(
            commonFormat: .pcmFormatFloat32, sampleRate: Transcriber.sampleRate, channels: 1,
            interleaved: false),
            let converter = AVAudioConverter(from: from, to: to)
        else { throw DictationError.format }
        input.installTap(onBus: 0, bufferSize: 4096, format: from) { pcm, _ in
            if let samples = convert(pcm, converter, to) { buffer.append(samples) }
        }
        let t3 = ContinuousClock.now
        audio.prepare()
        do {
            try audio.start()
        } catch {
            input.removeTap(onBus: 0)
            throw error
        }
        let t4 = ContinuousClock.now
        Timings.log(
            "audio: category \(Timings.ms(t1 - t0)), activate \(Timings.ms(t2 - t1)), "
                + "input node+converter+tap \(Timings.ms(t3 - t2)), engine start \(Timings.ms(t4 - t3)) "
                + "(\(from.sampleRate) Hz)")
    }

    /// One tap buffer as 16 kHz mono samples (on the tap's thread).
    static func convert(_ pcm: AVAudioPCMBuffer, _ converter: AVAudioConverter, _ to: AVAudioFormat) -> [Float]? {
        let ratio = to.sampleRate / pcm.format.sampleRate
        let capacity = AVAudioFrameCount(Double(pcm.frameLength) * ratio) + 32
        guard let out = AVAudioPCMBuffer(pcmFormat: to, frameCapacity: capacity) else { return nil }
        var fed = false
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if fed {
                status.pointee = .noDataNow
                return nil
            }
            fed = true
            status.pointee = .haveData
            return pcm
        }
        guard error == nil, let data = out.floatChannelData else { return nil }
        return Array(UnsafeBufferPointer(start: data[0], count: Int(out.frameLength)))
    }
}

/// Dictation's haptics, through UIKit's feedback generators (so the
/// Settings switch "System Haptics" turns them off). None in the
/// background.
@MainActor
final class DictationHaptics {
    private let impact = UIImpactFeedbackGenerator(style: .medium)
    private let notice = UINotificationFeedbackGenerator()

    /// At the tap, so the recording cue lands on time.
    func prepare() {
        impact.prepare()
        notice.prepare()
    }

    func play(_ cue: Dictation.Cue) {
        guard UIApplication.shared.applicationState == .active else { return }
        switch cue {
        case .recording: impact.impactOccurred()
        case .limit: notice.notificationOccurred(.warning)
        case .failed: notice.notificationOccurred(.error)
        }
    }
}

@MainActor
final class Dictation {
    enum State { case idle, listening, working }

    /// A haptic: recording is live, it stopped by itself (at the limit, or
    /// the audio was taken away), or it failed.
    enum Cue: Equatable { case recording, limit, failed }

    /// The speech model, as the page hears of it.
    enum Model: String { case cold, loading, ready, failed }

    /// Error codes the page knows.
    enum Failure: String {
        case denied, noModel = "no_model", failed
    }

    /// A longer recording stops by itself.
    static let maxSeconds: Double = 300
    /// This one's limit (the tests shorten it).
    var maxSeconds = Dictation.maxSeconds
    /// UserDefaults: the install (`DictationModel.install`) the model last loaded under.
    static let loadedKey = "dictationModelLoaded"

    /// Events for the page.
    var send: ([String: Any]) -> Void = { _ in }

    // Hooks: the tests (and the debug stand-in) replace them.
    /// The model's folder (nil: this build has none).
    var modelDir: () -> URL? = { DictationModel.bundled() }
    /// Loads and warms the model, off the main thread.
    var loadModel: @Sendable (URL) async throws -> any SpeechModel = Dictation.loadTranscriber
    var mic: Microphone
    /// Text so far, every this often while listening (after the last pass ends).
    var partialEvery: Duration = .milliseconds(600)
    var defaults: UserDefaults = .standard
    var install: String = DictationModel.install()
    /// The haptics: readied at the tap, then played (`Cue`).
    var prepareCue: () -> Void
    var cue: (Cue) -> Void

    private(set) var state: State = .idle
    private(set) var model: Model = .cold
    /// The load under way is the first of this install (the slow one).
    private(set) var firstLoad = false
    private var speech: (any SpeechModel)?
    /// The one load under way: a warm-up, a tap and a stop share it.
    private var loading: Task<any SpeechModel, Error>?
    private let buffer = SampleBuffer()
    /// Bumped by every start and cancel: a pass of an older one is dropped.
    private var generation = 0
    private var partials: Task<Void, Never>?
    private var lastText = ""
    /// Dictations since launch, and when this one was tapped (the timings).
    private var dictations = 0
    private var tappedAt = ContinuousClock.now

    init() {
        mic = Microphone.live()
        let haptics = DictationHaptics()
        prepareCue = { haptics.prepare() }
        cue = { haptics.play($0) }
        #if DEBUG
        if let text = Self.fakeText { fakeHooks(text) }
        #endif
    }

    // MARK: Events

    nonisolated static func event(_ state: String, text: String? = nil) -> [String: Any] {
        var e: [String: Any] = ["event": "dictation", "state": state]
        if let text { e["text"] = text }
        return e
    }

    nonisolated static func failure(_ f: Failure, _ message: String) -> [String: Any] {
        ["event": "dictation", "state": "error", "error": f.rawValue, "message": message]
    }

    /// An event, with the model's state on it.
    private func emit(_ e: [String: Any]) {
        var e = e
        e["model"] = model.rawValue
        if model == .loading, firstLoad { e["first"] = true }
        send(e)
    }

    /// The model's state alone (a fresh page asks with `settings`).
    func announce() {
        guard modelDir() != nil else { return }
        emit(["event": "dictation", "state": "model"])
    }

    // MARK: The model

    /// Load the model ahead of a tap: once, and nothing while it loads or
    /// is loaded. After a failed load it tries again (the page's Retry).
    func warm() {
        _ = load()
    }

    /// Let the model go (a memory warning), unless it is in use; the next
    /// warm-up or tap loads it again.
    func release() {
        guard speech != nil, loading == nil, state == .idle else { return }
        speech = nil
        model = .cold
        NSLog("rlord: the speech model was let go (memory warning)")
        Timings.log("model: let go (memory warning)")
        announce()
    }

    /// The loaded model, or its load (nil: this build has none).
    private func load() -> Task<any SpeechModel, Error>? {
        if let speech { return Task { speech } }
        if let loading { return loading }
        guard let dir = modelDir() else { return nil }
        firstLoad = defaults.string(forKey: Self.loadedKey) != install
        Timings.log("model: load starts (first on this install: \(firstLoad), dictations so far: \(dictations))")
        model = .loading
        announce()
        let load = loadModel
        let first = firstLoad
        let t = Task<any SpeechModel, Error> {
            do {
                return try await Task.detached(priority: .userInitiated) { try await load(dir) }.value
            } catch {
                // Before anyone awaiting the load hears of it: a stop's
                // last pass reads it to tell a failed load from a failed pass.
                self.model = .failed
                throw error
            }
        }
        loading = t
        let started = ContinuousClock.now
        Task {
            do {
                speech = try await t.value
                model = .ready
                defaults.set(install, forKey: Self.loadedKey)
                NSLog("rlord: the speech model is ready in \(ContinuousClock.now - started) (first on this install: \(first))")
                Timings.log("model: ready in \(Timings.ms(ContinuousClock.now - started)) (first on this install: \(first))")
            } catch {
                model = .failed
                NSLog("rlord: the speech model didn't load: \(error)")
                Timings.log("model: failed after \(Timings.ms(ContinuousClock.now - started)): \(error)")
            }
            loading = nil
            firstLoad = false
            announce()
        }
        return t
    }

    /// The real model: loaded, then one pass over silence.
    nonisolated static let loadTranscriber: @Sendable (URL) async throws -> any SpeechModel = { dir in
        let started = ContinuousClock.now
        let t = try await Transcriber.load(from: dir)
        let loaded = ContinuousClock.now
        try await t.warmUp()
        NSLog("rlord: speech model loaded in \(loaded - started), warmed up in \(ContinuousClock.now - loaded)")
        Timings.log("model: loadLocal \(Timings.ms(loaded - started)), warm-up pass \(Timings.ms(ContinuousClock.now - loaded))")
        return t
    }

    // MARK: Start, stop, cancel

    func start() {
        guard state == .idle else { return }
        // The load starts with the tap if it hasn't yet (and during the
        // microphone's prompt the first time).
        guard let model = load() else {
            send(Self.failure(.noModel, "This build has no speech model."))
            return
        }
        generation += 1
        let gen = generation
        state = .listening
        lastText = ""
        buffer.clear()
        dictations += 1
        let n = dictations
        let tapped = ContinuousClock.now
        tappedAt = tapped
        prepareCue()
        Timings.log("dictation \(n): tap (model \(self.model.rawValue))")
        Task {
            let allowed = await mic.permission()
            Timings.log("dictation \(n): permission \(allowed) after \(Timings.ms(ContinuousClock.now - tapped))")
            guard allowed else {
                guard gen == generation else { return }
                state = .idle
                emit(Self.failure(.denied, "Microphone access is off for rlord. Turn it on in Settings."))
                return
            }
            guard gen == generation, state == .listening else { return }
            do {
                let t = ContinuousClock.now
                try mic.start(buffer)
                Timings.log("dictation \(n): microphone started in \(Timings.ms(ContinuousClock.now - t)), "
                    + "\(Timings.ms(ContinuousClock.now - tapped)) after the tap")
            } catch {
                state = .idle
                cue(.failed)
                emit(Self.failure(.failed, "The microphone didn't start: \(error.localizedDescription)"))
                return
            }
            // Taken away mid-recording (a call, a route change): what was
            // said so far becomes text, as at the limit.
            mic.watch { self.audioLost(gen, n) }
            // Recording starts at once; the text follows once the model is ready.
            cue(.recording)
            emit(Self.event("listening", text: ""))
            partials = Task { await self.partialLoop(gen, model, n) }
        }
    }

    /// Stop listening and make text of what was said. The last pass, to
    /// await (the shell keeps the app running for it in the background);
    /// nil when not listening.
    @discardableResult
    func stop() -> Task<Void, Never>? {
        guard state == .listening, let model = load() else { return nil }
        let gen = generation
        stopAudio()
        state = .working
        emit(Self.event("working", text: lastText))
        let samples = buffer.snapshot()
        buffer.clear()
        let number = dictations
        let stopped = ContinuousClock.now
        let tapped = tappedAt
        return Task {
            var text = ""
            do {
                // Under a quarter of a second is a tap, not speech.
                if samples.count > Int(Transcriber.sampleRate / 4) {
                    let m = try await model.value
                    let began = ContinuousClock.now
                    text = try await m.transcribe(samples)
                    Timings.log(String(
                        format: "dictation %d: final: %.2fs of audio in %@ (model wait %@), done %@ after Done, %@ after the tap",
                        number, Double(samples.count) / Transcriber.sampleRate,
                        Timings.ms(ContinuousClock.now - began), Timings.ms(began - stopped),
                        Timings.ms(ContinuousClock.now - stopped), Timings.ms(ContinuousClock.now - tapped)))
                }
            } catch {
                guard gen == generation else { return }
                state = .idle
                cue(.failed)
                // A failed load says so itself (`model: failed`, with Retry).
                if self.model == .failed {
                    emit(Self.event("idle"))
                } else {
                    emit(Self.failure(.failed, "Couldn't make text of it: \(error.localizedDescription)"))
                }
                return
            }
            guard gen == generation else { return }
            state = .idle
            emit(Self.event("done", text: text))
        }
    }

    /// The microphone was taken away while listening: stopped by itself,
    /// felt as at the limit, and what was said is kept.
    private func audioLost(_ gen: Int, _ number: Int) {
        guard gen == generation, state == .listening else { return }
        NSLog("rlord: dictation \(number): the audio was taken away; stopping")
        Timings.log("dictation \(number): audio taken away (interruption or route change): stopping")
        cue(.limit)
        stop()
    }

    func cancel() {
        generation += 1
        if state == .listening { stopAudio() }
        state = .idle
        buffer.clear()
        emit(Self.event("idle"))
    }

    private func stopAudio() {
        mic.stop()
        partials?.cancel()
        partials = nil
    }

    /// While listening: the text so far, one pass after another.
    private func partialLoop(_ gen: Int, _ model: Task<any SpeechModel, Error>, _ number: Int) async {
        let t: any SpeechModel
        let tapped = tappedAt
        do {
            t = try await model.value
            Timings.log("dictation \(number): model in hand \(Timings.ms(ContinuousClock.now - tapped)) after the tap")
        } catch {
            // The page shows the failed load (with Retry); what was said is dropped.
            guard gen == generation, state == .listening else { return }
            cue(.failed)
            cancel()
            return
        }
        var done = 0
        var pass = 0
        var loggedFirst = false
        while gen == generation, state == .listening {
            try? await Task.sleep(for: partialEvery)
            guard gen == generation, state == .listening else { return }
            let n = buffer.count
            if Double(n) > maxSeconds * Transcriber.sampleRate {
                cue(.limit)
                stop()
                return
            }
            // A pass once there is half a second, then each time a third more has come.
            guard n > Int(Transcriber.sampleRate / 2), n - done > Int(Transcriber.sampleRate / 3) else { continue }
            done = n
            if !loggedFirst, let first = buffer.firstAt {
                loggedFirst = true
                Timings.log("dictation \(number): first audio \(Timings.ms(first - tapped)) after the tap")
            }
            pass += 1
            let audio = buffer.snapshot()
            let began = ContinuousClock.now
            let result = try? await t.transcribe(audio)
            Timings.log(String(
                format: "dictation %d: partial %d: %.2fs of audio in %@, %@ after the tap%@", number, pass,
                Double(audio.count) / Transcriber.sampleRate, Timings.ms(ContinuousClock.now - began),
                Timings.ms(ContinuousClock.now - tapped), result == nil ? " (failed)" : ""))
            guard let text = result else { continue }
            guard gen == generation, state == .listening else { return }
            lastText = text
            emit(Self.event("listening", text: text))
        }
    }

    // MARK: A stand-in (debug builds)

    /// UI tests and screenshots: `-rlordFakeDictation "<text>"` plays
    /// dictation without the microphone or the model, a word at a time
    /// (one every quarter second), listening until stopped. With
    /// `-rlordFakeModelSeconds N` its stand-in model takes N seconds to
    /// load (debug builds only).
    static var fakeText: String? {
        #if DEBUG
        UserDefaults.standard.string(forKey: "rlordFakeDictation")
        #else
        nil
        #endif
    }

    #if DEBUG
    private func fakeHooks(_ text: String) {
        let seconds = UserDefaults.standard.double(forKey: "rlordFakeModelSeconds")
        modelDir = { URL(fileURLWithPath: "/fake-model") }
        loadModel = { _ in
            if seconds > 0 { try await Task.sleep(for: .seconds(seconds)) }
            return FakeSpeech(text: text)
        }
        let silence = [Float](repeating: 0, count: 4_000)
        // Samples arrive as if spoken, so the passes have something to read.
        var feed: Task<Void, Never>?
        mic = Microphone(
            permission: { true },
            start: { buffer in
                feed = Task { @MainActor in
                    while !Task.isCancelled {
                        buffer.append(silence)
                        try? await Task.sleep(for: .milliseconds(250))
                    }
                }
            },
            stop: { feed?.cancel() })
        partialEvery = .milliseconds(250)
    }
    #endif
}

#if DEBUG
/// The stand-in model: the fake text, a word per quarter second of audio.
struct FakeSpeech: SpeechModel {
    let text: String

    func transcribe(_ samples: [Float]) async throws -> String {
        let words = text.split(separator: " ")
        let n = min(words.count, samples.count / 4_000)
        return words.prefix(n).joined(separator: " ")
    }
}
#endif

enum DictationError: Error {
    case format
}

/// What takes the microphone away mid-recording: an interruption (a call,
/// Siri, an alarm), the engine stopping itself on a configuration change
/// (a route change: headphones in or out, a Bluetooth microphone), or the
/// media services resetting. Each leaves the engine stopped and the tap
/// silent, so recording would carry on with nothing coming in.
@MainActor
final class AudioLost {
    private var observers: [NSObjectProtocol] = []

    func begin(_ engine: AVAudioEngine, _ then: @escaping @MainActor () -> Void) {
        end()
        let center = NotificationCenter.default
        let fire: @Sendable (Notification) -> Void = { [weak self] note in
            if note.name == AVAudioSession.interruptionNotification {
                let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                guard raw.flatMap(AVAudioSession.InterruptionType.init) == .began else { return }
            }
            MainActor.assumeIsolated {
                guard let self, !self.observers.isEmpty else { return }
                self.end()
                then()
            }
        }
        let session = AVAudioSession.sharedInstance()
        observers = [
            center.addObserver(
                forName: AVAudioSession.interruptionNotification, object: session, queue: .main, using: fire),
            center.addObserver(
                forName: AVAudioSession.mediaServicesWereResetNotification, object: session, queue: .main,
                using: fire),
            center.addObserver(
                forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main, using: fire),
        ]
    }

    func end() {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers = []
    }
}
