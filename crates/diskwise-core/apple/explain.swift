// diskwise-explain-apple: asks Apple's on-device model (Foundation Models,
// macOS 26+) to explain a folder. Built by diskwise-core's build.rs and
// embedded in diskwise; nothing here touches the disk or the network.
//
// Protocol (one request per run), JSON on stdin and one JSON line on stdout:
//   in:  {"instructions": "...", "prompt": "..."}
//   out: {"ok": true, "text": "<JSON object>"}
//        {"ok": false, "unavailable": "<reason>"}   model can't be used here
//        {"ok": false, "error": "<message>"}        this request failed
// `--check` only reports availability: {"ok": true} or the unavailable form.
//
// The answer's shape is fixed with a runtime schema (the @Generable macros
// need Xcode; this builds with the Command Line Tools alone). diskwise still
// validates every answer.

import Foundation
import FoundationModels

func emit(_ object: [String: Any]) -> Never {
    let data = (try? JSONSerialization.data(withJSONObject: object)) ?? Data("{\"ok\":false}".utf8)
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data("\n".utf8))
    exit(0)
}

struct Request: Decodable {
    let instructions: String
    let prompt: String
}

let model = SystemLanguageModel.default
if case .unavailable(let reason) = model.availability {
    emit(["ok": false, "unavailable": String(describing: reason)])
}
if CommandLine.arguments.contains("--check") {
    emit(["ok": true])
}

let input = FileHandle.standardInput.readDataToEndOfFile()
guard let request = try? JSONDecoder().decode(Request.self, from: input) else {
    emit(["ok": false, "error": "the request isn't valid JSON"])
}

func choice(_ name: String, _ values: [String]) -> DynamicGenerationSchema {
    DynamicGenerationSchema(name: name, anyOf: values)
}
let text = DynamicGenerationSchema(type: String.self)
let root = DynamicGenerationSchema(
    name: "Explanation",
    properties: [
        .init(name: "what", description: "One or two plain sentences: what this folder holds.", schema: text),
        .init(name: "owner", description: "The app, tool or system component that owns it, or unknown.", schema: text),
        .init(name: "category", schema: choice("Category", [
            "cache", "logs", "regenerable", "app_managed", "developer", "user_data", "system", "unknown",
        ])),
        .init(name: "regenerable", schema: choice("Regenerable", ["yes", "no", "unknown"])),
        .init(name: "how_to_clear", description: "The safest way to reclaim the space, or why to leave it alone.", schema: text),
        .init(name: "confidence", schema: choice("Confidence", ["low", "medium", "high"])),
    ]
)

do {
    let schema = try GenerationSchema(root: root, dependencies: [])
    let session = LanguageModelSession(instructions: request.instructions)
    let response = try await session.respond(
        to: request.prompt,
        schema: schema,
        options: GenerationOptions(sampling: .greedy)
    )
    emit(["ok": true, "text": response.content.jsonString])
} catch {
    emit(["ok": false, "error": String(describing: error)])
}
