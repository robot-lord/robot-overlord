// Speech to text on the phone: the bundled Parakeet model, loaded from its
// folder with FluidAudio's local loader (`AsrModels.loadLocal`, which never
// downloads), and run on 16 kHz mono samples. The audio never leaves the
// phone.

@preconcurrency import CoreML
import FluidAudio
import Foundation

/// One loaded model; transcriptions run one at a time.
public actor Transcriber {
    /// The model's files, as `cargo xtask app model` bundles them.
    public static let requiredFiles = [
        "Preprocessor.mlmodelc", "Encoder.mlmodelc", "Decoder.mlmodelc", "JointDecisionv3.mlmodelc",
        "parakeet_vocab.json",
    ]
    /// The sample rate `transcribe` takes.
    public static let sampleRate: Double = 16_000

    private let manager: AsrManager

    private init(manager: AsrManager) {
        self.manager = manager
    }

    /// Whether `dir` holds every file the model needs.
    public static func complete(_ dir: URL) -> Bool {
        requiredFiles.allSatisfy { FileManager.default.fileExists(atPath: dir.appendingPathComponent($0).path) }
    }

    /// Load the model from `dir`. The first load after the app is
    /// installed or updated compiles it for the Neural Engine and is much
    /// slower; the OS keeps that, so later loads only read it in.
    public static func load(from dir: URL) async throws -> Transcriber {
        let models = try AsrModels.loadLocal(from: dir, version: .v3)
        return Transcriber(manager: AsrManager(config: .default, models: models))
    }

    /// One pass over a second of silence, so the first real one is quick
    /// (Core ML sets up the model's first prediction lazily).
    public func warmUp() async throws {
        _ = try await transcribe([])
    }

    /// The text for 16 kHz mono samples ("" for silence).
    public func transcribe(_ samples: [Float]) async throws -> String {
        // Parakeet wants at least a second of audio: pad a short clip with silence.
        let minimum = Int(Self.sampleRate)
        let input = samples.count >= minimum ? samples : samples + [Float](repeating: 0, count: minimum - samples.count)
        var state = TdtDecoderState.make(decoderLayers: AsrModelVersion.v3.decoderLayers)
        let result = try await manager.transcribe(input, decoderState: &state)
        return result.text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
