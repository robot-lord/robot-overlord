// On-device dictation (a test build): the microphone through AVAudioEngine,
// 16 kHz mono samples kept in memory, and the bundled Parakeet model
// (RlordDictation) turning them into text. The page starts and stops it
// (`dictate_start`, `dictate_stop`, `dictate_cancel`) and gets `dictation`
// events: `listening` with the text so far, `working` while the last pass
// runs, `done` with the text, `idle` after a cancel, and `error`. The audio
// never leaves the phone and is dropped when the text is made.

import AVFoundation
import Foundation
import RlordDictation

/// The bundled model's folder (`cargo xtask app model` puts it there).
enum DictationModel {
    static let folder = "dictation/parakeet-tdt-0.6b-v3"

    /// The model's folder in `bundle`, or nil when this build has none.
    static func bundled(_ bundle: Bundle = .main) -> URL? {
        guard let dir = bundle.resourceURL?.appendingPathComponent(folder), Transcriber.complete(dir)
        else { return nil }
        return dir
    }
}

/// What the tap appends and the passes read, across threads.
final class SampleBuffer: @unchecked Sendable {
    private let lock = NSLock()
    private var samples: [Float] = []

    func append(_ more: [Float]) {
        lock.lock()
        samples.append(contentsOf: more)
        lock.unlock()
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
        lock.unlock()
    }
}

@MainActor
final class Dictation {
    enum State { case idle, listening, working }

    /// Error codes the page knows.
    enum Failure: String {
        case denied, noModel = "no_model", failed
    }

    /// Text so far, every this often while listening (after the last pass ends).
    static let partialEvery: Duration = .milliseconds(600)
    /// A longer recording stops by itself.
    static let maxSeconds: Double = 300

    /// Events for the page.
    var send: ([String: Any]) -> Void = { _ in }

    private(set) var state: State = .idle
    private var transcriber: Transcriber?
    private var loading: Task<Transcriber, Error>?
    private let audio = AVAudioEngine()
    private let buffer = SampleBuffer()
    /// Bumped by every start and cancel: a pass of an older one is dropped.
    private var generation = 0
    private var partials: Task<Void, Never>?
    private var lastText = ""
    private var modelDir: URL?

    // MARK: Events

    nonisolated static func event(_ state: String, text: String? = nil, loading: Bool? = nil) -> [String: Any] {
        var e: [String: Any] = ["event": "dictation", "state": state]
        if let text { e["text"] = text }
        if let loading { e["loading"] = loading }
        return e
    }

    nonisolated static func failure(_ f: Failure, _ message: String) -> [String: Any] {
        ["event": "dictation", "state": "error", "error": f.rawValue, "message": message]
    }

    // MARK: Start, stop, cancel

    func start() {
        guard state == .idle else { return }
        #if DEBUG
        if let text = Self.fakeText {
            fakeStart(text)
            return
        }
        #endif
        guard let dir = DictationModel.bundled() else {
            send(Self.failure(.noModel, "This build has no speech model."))
            return
        }
        modelDir = dir
        generation += 1
        let gen = generation
        state = .listening
        lastText = ""
        buffer.clear()
        Task {
            guard await AVAudioApplication.requestRecordPermission() else {
                guard gen == generation else { return }
                state = .idle
                send(Self.failure(.denied, "Microphone access is off for rlord. Turn it on in Settings."))
                return
            }
            guard gen == generation, state == .listening else { return }
            do {
                try startAudio()
            } catch {
                state = .idle
                send(Self.failure(.failed, "The microphone didn't start: \(error.localizedDescription)"))
                return
            }
            // Recording starts at once; the model loads beside it the first time.
            send(Self.event("listening", text: "", loading: transcriber == nil))
            let model = load(dir)
            partials = Task { await self.partialLoop(gen, model) }
        }
    }

    func stop() {
        #if DEBUG
        if Self.fakeText != nil {
            fakeStop()
            return
        }
        #endif
        guard state == .listening, let dir = modelDir else { return }
        let gen = generation
        stopAudio()
        state = .working
        send(Self.event("working", text: lastText))
        let samples = buffer.snapshot()
        buffer.clear()
        let model = load(dir)
        Task {
            var text = ""
            do {
                // Under a quarter of a second is a tap, not speech.
                if samples.count > Int(Transcriber.sampleRate / 4) {
                    text = try await model.value.transcribe(samples)
                }
            } catch {
                guard gen == generation else { return }
                state = .idle
                send(Self.failure(.failed, "Couldn't make text of it: \(error.localizedDescription)"))
                return
            }
            guard gen == generation else { return }
            state = .idle
            send(Self.event("done", text: text))
        }
    }

    func cancel() {
        generation += 1
        #if DEBUG
        fake?.cancel()
        #endif
        if state == .listening, Self.fakeText == nil { stopAudio() }
        state = .idle
        buffer.clear()
        send(Self.event("idle"))
    }

    // MARK: A stand-in (debug builds)

    /// UI tests and screenshots: `-rlordFakeDictation "<text>"` plays
    /// dictation without the microphone or the model, a word at a time,
    /// listening until stopped (debug builds only).
    static var fakeText: String? {
        #if DEBUG
        UserDefaults.standard.string(forKey: "rlordFakeDictation")
        #else
        nil
        #endif
    }

    #if DEBUG
    private var fake: Task<Void, Never>?
    private var fakeSaid = ""

    private func fakeStart(_ text: String) {
        generation += 1
        let gen = generation
        state = .listening
        fakeSaid = ""
        send(Self.event("listening", text: "", loading: false))
        fake = Task {
            for word in text.split(separator: " ") {
                try? await Task.sleep(for: .milliseconds(250))
                guard gen == generation, state == .listening else { return }
                fakeSaid = fakeSaid.isEmpty ? String(word) : "\(fakeSaid) \(word)"
                send(Self.event("listening", text: fakeSaid))
            }
        }
    }

    private func fakeStop() {
        guard state == .listening else { return }
        fake?.cancel()
        state = .idle
        send(Self.event("working", text: fakeSaid))
        send(Self.event("done", text: fakeSaid))
    }
    #endif

    // MARK: The model

    /// The loaded model, or its load (once; a failed load is tried again next time).
    private func load(_ dir: URL) -> Task<Transcriber, Error> {
        if let transcriber { return Task { transcriber } }
        if let loading { return loading }
        let t = Task.detached(priority: .userInitiated) { try await Transcriber.load(from: dir) }
        loading = t
        Task {
            do {
                transcriber = try await t.value
            } catch {
                NSLog("rlord: the speech model didn't load: \(error)")
            }
            loading = nil
        }
        return t
    }

    /// While listening: the text so far, one pass after another.
    private func partialLoop(_ gen: Int, _ model: Task<Transcriber, Error>) async {
        let t: Transcriber
        do {
            t = try await model.value
        } catch {
            guard gen == generation, state == .listening else { return }
            cancel()
            send(Self.failure(.failed, "The speech model didn't load: \(error.localizedDescription)"))
            return
        }
        var done = 0
        while gen == generation, state == .listening {
            try? await Task.sleep(for: Self.partialEvery)
            guard gen == generation, state == .listening else { return }
            let n = buffer.count
            if Double(n) > Self.maxSeconds * Transcriber.sampleRate {
                stop()
                return
            }
            // A pass once there is half a second, then each time a third more has come.
            guard n > Int(Transcriber.sampleRate / 2), n - done > Int(Transcriber.sampleRate / 3) else { continue }
            done = n
            guard let text = try? await t.transcribe(buffer.snapshot()) else { continue }
            guard gen == generation, state == .listening else { return }
            lastText = text
            send(Self.event("listening", text: text, loading: false))
        }
    }

    // MARK: The microphone

    private func startAudio() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.record, mode: .default)
        try session.setActive(true)
        let input = audio.inputNode
        let from = input.outputFormat(forBus: 0)
        guard let to = AVAudioFormat(
            commonFormat: .pcmFormatFloat32, sampleRate: Transcriber.sampleRate, channels: 1,
            interleaved: false),
            let converter = AVAudioConverter(from: from, to: to)
        else { throw DictationError.format }
        let buffer = buffer
        input.installTap(onBus: 0, bufferSize: 4096, format: from) { pcm, _ in
            if let samples = Self.convert(pcm, converter, to) { buffer.append(samples) }
        }
        audio.prepare()
        do {
            try audio.start()
        } catch {
            input.removeTap(onBus: 0)
            throw error
        }
    }

    private func stopAudio() {
        audio.inputNode.removeTap(onBus: 0)
        audio.stop()
        partials?.cancel()
        partials = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// One tap buffer as 16 kHz mono samples (on the tap's thread).
    nonisolated static func convert(_ pcm: AVAudioPCMBuffer, _ converter: AVAudioConverter, _ to: AVAudioFormat)
        -> [Float]?
    {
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

enum DictationError: Error {
    case format
}
