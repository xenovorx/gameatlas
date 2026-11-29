//! Small geometry helpers shared by collectors.

use gameatlas_protocol::North;

/// Heading in degrees clockwise from map-up for a movement of `(dx, dz)` on the world ground plane.
/// Returns a value in `[0, 360)`.
pub fn heading_from_delta(dx: f64, dz: f64, north: North) -> f64 {
    // Screen vector: right = +x; up = -z (NegZ) or +z (PosZ).
    let up = match north {
        North::NegZ => -dz,
        North::PosZ => dz,
    };
    normalize_deg(dx.atan2(up).to_degrees())
}

/// Heading clockwise from map-up for a game yaw where 0 points toward `+z` and 90 toward `+x`
/// (Longshot's `facing`).
pub fn heading_from_yaw_z0_x90(yaw_deg: f64, north: North) -> f64 {
    let r = yaw_deg.to_radians();
    heading_from_delta(r.sin(), r.cos(), north)
}

pub fn normalize_deg(d: f64) -> f64 {
    let r = d.rem_euclid(360.0);
    if r >= 360.0 { 0.0 } else { r }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9 || (a - b).abs() > 360.0 - 1e-9
    }

    #[test]
    fn delta_headings_neg_z_north() {
        assert!(close(heading_from_delta(0.0, -1.0, North::NegZ), 0.0)); // up
        assert!(close(heading_from_delta(1.0, 0.0, North::NegZ), 90.0)); // right
        assert!(close(heading_from_delta(0.0, 1.0, North::NegZ), 180.0)); // down
        assert!(close(heading_from_delta(-1.0, 0.0, North::NegZ), 270.0)); // left
    }

    #[test]
    fn longshot_yaw() {
        // facing 0 = toward +z = down the map when north is -z
        assert!(close(heading_from_yaw_z0_x90(0.0, North::NegZ), 180.0));
        assert!(close(heading_from_yaw_z0_x90(90.0, North::NegZ), 90.0));
        assert!(close(heading_from_yaw_z0_x90(-90.0, North::NegZ), 270.0));
        assert!(close(heading_from_yaw_z0_x90(0.0, North::PosZ), 0.0));
    }
}
