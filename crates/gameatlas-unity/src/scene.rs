//! GameObjects and Transforms: names, hierarchy paths, components and world positions.

use crate::assets::{Assets, ObjRef};
use crate::serialized::class;
use crate::value::{PPtr, Value};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct GameObject {
    pub name: String,
    pub active: bool,
    pub layer: u32,
    pub components: Vec<PPtr>,
}

impl GameObject {
    pub fn from_value(v: &Value) -> Result<Self> {
        let components = v
            .field("m_Component")?
            .as_array()
            .context("m_Component")?
            .iter()
            .map(|c| c.get("component").and_then(Value::as_pptr).context("component"))
            .collect::<Result<_>>()?;
        Ok(Self {
            name: v.str_of("m_Name")?.to_string(),
            active: v.field("m_IsActive")?.as_bool().unwrap_or(true),
            layer: v.i64_of("m_Layer")? as u32,
            components,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Transform {
    pub game_object: PPtr,
    pub local_position: [f64; 3],
    /// Quaternion x, y, z, w.
    pub local_rotation: [f64; 4],
    pub local_scale: [f64; 3],
    pub children: Vec<PPtr>,
    pub father: PPtr,
}

impl Transform {
    pub fn from_value(v: &Value) -> Result<Self> {
        let q = v.field("m_LocalRotation")?.floats(&["x", "y", "z", "w"]).context("m_LocalRotation")?;
        Ok(Self {
            game_object: v.pptr_of("m_GameObject")?,
            local_position: v.vec3_of("m_LocalPosition")?,
            local_rotation: [q[0], q[1], q[2], q[3]],
            local_scale: v.vec3_of("m_LocalScale")?,
            children: v.field("m_Children")?.as_array().context("m_Children")?.iter().filter_map(Value::as_pptr).collect(),
            father: v.pptr_of("m_Father")?,
        })
    }

    /// Translation × rotation × scale.
    pub fn local_matrix(&self) -> Mat4 {
        let [x, y, z, w] = self.local_rotation;
        let [sx, sy, sz] = self.local_scale;
        let [tx, ty, tz] = self.local_position;
        let r = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
            [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
            [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        Mat4([
            [r[0][0] * sx, r[0][1] * sy, r[0][2] * sz, tx],
            [r[1][0] * sx, r[1][1] * sy, r[1][2] * sz, ty],
            [r[2][0] * sx, r[2][1] * sy, r[2][2] * sz, tz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }
}

/// A 4×4 matrix, row-major, acting on column vectors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4(pub [[f64; 4]; 4]);

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);

    pub fn mul(&self, o: &Mat4) -> Mat4 {
        let mut m = [[0.0; 4]; 4];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..4).map(|k| self.0[i][k] * o.0[k][j]).sum();
            }
        }
        Mat4(m)
    }

    pub fn translation(&self) -> [f64; 3] {
        [self.0[0][3], self.0[1][3], self.0[2][3]]
    }

    /// The length of each axis (scale, if there is no shear).
    pub fn axis_scale(&self) -> [f64; 3] {
        let col = |j: usize| (0..3).map(|i| self.0[i][j] * self.0[i][j]).sum::<f64>().sqrt();
        [col(0), col(1), col(2)]
    }
}

/// A GameObject with where it sits in the world.
#[derive(Debug, Clone)]
pub struct SceneObject {
    pub game_object: ObjRef,
    pub transform: ObjRef,
    pub name: String,
    /// `Parent/Child/Name` from the root.
    pub path: String,
    pub active: bool,
    pub world: Mat4,
}

impl SceneObject {
    pub fn position(&self) -> [f64; 3] {
        self.world.translation()
    }
}

impl Assets {
    pub fn game_object(&self, o: ObjRef) -> Result<GameObject> {
        GameObject::from_value(&self.read(o)?)
    }

    pub fn transform(&self, o: ObjRef) -> Result<Transform> {
        Transform::from_value(&self.read(o)?)
    }

    /// The first component of a class (or one of the classes) on a GameObject.
    pub fn component(&self, go: ObjRef, class_ids: &[i32]) -> Result<Option<ObjRef>> {
        let g = self.game_object(go)?;
        Ok(g.components.iter().filter_map(|p| self.resolve(go.file, *p)).find(|c| {
            self.info(*c).is_some_and(|i| class_ids.contains(&i.class_id))
        }))
    }

    /// The GameObject's Transform (or RectTransform).
    pub fn transform_of(&self, go: ObjRef) -> Result<ObjRef> {
        self.component(go, &[class::TRANSFORM, class::RECT_TRANSFORM])?.context("GameObject without a Transform")
    }

    /// The Transform's place in the world (the parents' transforms applied).
    pub fn world_matrix(&self, t: ObjRef) -> Result<Mat4> {
        let mut chain = Vec::new();
        let mut cur = Some(t);
        while let Some(c) = cur {
            if chain.len() > 256 {
                bail!("transform hierarchy deeper than 256 (a loop?)");
            }
            let tr = self.transform(c)?;
            chain.push(tr.local_matrix());
            cur = self.resolve(c.file, tr.father);
        }
        Ok(chain.iter().rev().fold(Mat4::IDENTITY, |acc, m| acc.mul(m)))
    }

    /// Every GameObject of one asset file with its hierarchy path and world matrix (each transform read once).
    pub fn scene_objects(&self, file: usize) -> Result<Vec<SceneObject>> {
        let f = &self.files[file];
        let mut transforms: HashMap<i64, Transform> = HashMap::new();
        let mut names: HashMap<i64, (String, bool)> = HashMap::new(); // GameObject path id → name, active
        for o in &f.objects {
            match o.class_id {
                class::TRANSFORM | class::RECT_TRANSFORM => {
                    transforms.insert(o.path_id, Transform::from_value(&f.read(o)?)?);
                }
                class::GAME_OBJECT => {
                    let g = GameObject::from_value(&f.read(o)?)?;
                    names.insert(o.path_id, (g.name, g.active));
                }
                _ => {}
            }
        }
        let mut world: HashMap<i64, (Mat4, String)> = HashMap::new();
        fn place(
            id: i64,
            transforms: &HashMap<i64, Transform>,
            names: &HashMap<i64, (String, bool)>,
            world: &mut HashMap<i64, (Mat4, String)>,
            depth: usize,
        ) -> (Mat4, String) {
            if let Some(w) = world.get(&id) {
                return w.clone();
            }
            let t = &transforms[&id];
            let name = names.get(&t.game_object.path_id).map(|n| n.0.clone()).unwrap_or_default();
            let parent = (t.father.file_id == 0 && transforms.contains_key(&t.father.path_id) && depth < 256)
                .then(|| place(t.father.path_id, transforms, names, world, depth + 1));
            let w = match parent {
                Some((m, p)) => (m.mul(&t.local_matrix()), format!("{p}/{name}")),
                None => (t.local_matrix(), name),
            };
            world.insert(id, w.clone());
            w
        }
        let mut out = Vec::new();
        let mut ids: Vec<i64> = transforms.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let (m, path) = place(id, &transforms, &names, &mut world, 0);
            let go = transforms[&id].game_object;
            let (name, active) = names.get(&go.path_id).cloned().unwrap_or_default();
            out.push(SceneObject {
                game_object: ObjRef { file, path_id: go.path_id },
                transform: ObjRef { file, path_id: id },
                name,
                path,
                active,
                world: m,
            });
        }
        Ok(out)
    }

    /// The class name of a MonoBehaviour's script (`tk2dTileMap`, `PlayMakerFSM`, …), if its MonoScript is loaded.
    pub fn script_name(&self, mb: ObjRef) -> Option<String> {
        let f = &self.files[mb.file];
        let (v, _) = f.read_prefix(f.object(mb.path_id)?).ok()?;
        let (_, s) = self.read_ptr(mb.file, v.pptr_of("m_Script").ok()?).ok()?;
        s.str_of("m_ClassName").ok().map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_and_scale_compose() {
        // Parent at (10, 0, 0), turned 90° about z, scaled ×2; child at local (1, 0, 0).
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let parent = Transform {
            game_object: PPtr::default(),
            local_position: [10.0, 0.0, 0.0],
            local_rotation: [0.0, 0.0, s, s],
            local_scale: [2.0, 2.0, 1.0],
            children: vec![],
            father: PPtr::default(),
        };
        let child = Transform { local_position: [1.0, 0.0, 0.0], local_rotation: [0.0, 0.0, 0.0, 1.0], local_scale: [1.0; 3], ..parent.clone() };
        let w = parent.local_matrix().mul(&child.local_matrix());
        let p = w.translation();
        assert!((p[0] - 10.0).abs() < 1e-9 && (p[1] - 2.0).abs() < 1e-9, "{p:?}");
        assert!((w.axis_scale()[0] - 2.0).abs() < 1e-9);
    }
}
