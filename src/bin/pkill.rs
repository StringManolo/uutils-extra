// pkill - signal processes based on name and other attributes.
//
// pgrep and pkill share one implementation: pgrep.rs holds the engine, this file selects the
// kill behaviour. (Same include! mechanism the multicall binary uses.)

#[allow(dead_code)]
mod engine {
    include!("pgrep.rs");
}

pub fn main() {
    engine::run(true)
}
