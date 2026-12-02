// Adapter between the pure C++ core and the cxx bridge types (rust::String,
// rust::Vec). Kept thin on purpose: all logic lives in core/.
#pragma once

#include <memory>

#include "filume/core.hpp"
#include "rust/cxx.h"

namespace filume::bridge {

struct AppInfo;
struct Resolution;
struct LaunchPlan;

class Engine {
public:
    rust::Vec<AppInfo> apps() const;
    Resolution resolve(rust::Str path) const;
    void remember(rust::Str extension, rust::Str app_id);
    void forget(rust::Str extension);
    LaunchPlan launch_plan(rust::Str app_id, rust::Str path) const;

private:
    core::Engine engine_;
};

std::unique_ptr<Engine> new_engine();

}  // namespace filume::bridge
