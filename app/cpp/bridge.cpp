#include "filume-app/cpp/bridge.hpp"
#include "filume-app/src/core_ffi.rs.h"

#include <string>

namespace filume::bridge {
namespace {

rust::String to_rust(std::string_view s) { return rust::String(s.data(), s.size()); }

std::string_view view(rust::Str s) { return {s.data(), s.size()}; }

}  // namespace

std::unique_ptr<Engine> new_engine() { return std::make_unique<Engine>(); }

rust::Vec<AppInfo> Engine::apps() const {
    rust::Vec<AppInfo> out;
    for (const auto& app : engine_.apps())
        out.push_back(AppInfo{to_rust(app.id), to_rust(app.name), to_rust(app.tagline), app.accent});
    return out;
}

Resolution Engine::resolve(rust::Str path) const {
    const core::Resolution r = engine_.resolve(std::string(path));
    return Resolution{
        to_rust(r.path),
        to_rust(r.file_name),
        to_rust(r.extension),
        r.size_bytes,
        to_rust(core::kind_id(r.detection.kind)),
        to_rust(core::kind_label(r.detection.kind)),
        to_rust(r.detection.label),
        to_rust(r.detection.mime),
        to_rust(core::method_label(r.detection.method)),
        to_rust(r.app_id),
        r.extension_mismatch,
        r.remembered,
        to_rust(r.error),
    };
}

void Engine::remember(rust::Str extension, rust::Str app_id) { engine_.remember(view(extension), view(app_id)); }

void Engine::forget(rust::Str extension) { engine_.forget(view(extension)); }

LaunchPlan Engine::launch_plan(rust::Str app_id, rust::Str path) const {
    const core::LaunchPlan plan = engine_.launch_plan(view(app_id), std::string(path));
    LaunchPlan out{to_rust(plan.program), {}};
    for (const auto& arg : plan.args) out.args.push_back(to_rust(arg));
    return out;
}

}  // namespace filume::bridge
