//! The arguments a tool of this image is made with: the `arguments` of
//! its template.

use serde::{Deserialize, Serialize};

// Every member is stated here and nowhere else: `--schema` prints this
// type's JSON Schema, which is the `schema` of the image's
// `.diverge/DIVERGE.md`, and `/register` reads the arguments as this
// type. An unknown member is refused, so a misspelled setting is never
// silently ignored.

/// The most slots there may be.
pub const MOST: u32 = 64;

/// How Switchboard-Authorizer is set up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    /// How many requests the script is run on at a time, each in up to 64 MiB
    /// of memory. The others wait, and are taken in the order they came.
    #[schemars(range(min = 1, max = 64))]
    pub concurrency: u32,
}

impl Arguments {
    /// The arguments, where they are in range.
    pub fn read(arguments: serde_json::Value) -> Result<Arguments, String> {
        let arguments: Arguments = serde_json::from_value(arguments).map_err(|error| error.to_string())?;
        match (1..=MOST).contains(&arguments.concurrency) {
            true => Ok(arguments),
            false => Err(format!("`concurrency` is from 1 to {MOST}, and {} is not", arguments.concurrency)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_arguments_are_read() {
        assert_eq!(Arguments::read(json!({ "concurrency": 64 })), Ok(Arguments { concurrency: MOST }));
        for wrong in [json!({}), json!({ "concurrency": 0 }), json!({ "concurrency": 65 }), json!({ "concurrency": "4" }), json!({ "concurrency": 4, "zone": "UTC" })] {
            assert!(Arguments::read(wrong.clone()).is_err(), "{wrong}");
        }
    }
}
