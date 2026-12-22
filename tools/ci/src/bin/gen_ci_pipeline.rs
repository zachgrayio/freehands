// Compatibility with the old Buildkite UI command until it uploads the YAML directly.
fn main() {
    print!("{}", include_str!("../../../../.buildkite/pipeline.yml"));
}
