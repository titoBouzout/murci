/// Somewhere a boat can be, and how deep it is at the lowest tide.
#[derive(Clone, Debug, PartialEq)]
pub struct Harbor {
    pub name: String,
    pub depth: f32,
}

/// What wants to leave.
#[derive(Clone, Debug, PartialEq)]
pub struct Boat {
    pub name: String,
    /// How far under the water it reaches, in meters.
    pub draft: f32,
}

impl Harbor {
    pub fn new(name: &str, depth: f32) -> Self {
        Harbor { name: name.to_string(), depth }
    }

    /// Whether a boat floats here with this much tide, and some to spare.
    pub fn is_deep_enough(&self, boat: &Boat, tide: f32) -> bool {
        const SPARE: f32 = 0.5;
        self.depth + tide >= boat.draft + SPARE
    }
}
