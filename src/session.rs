use serde::{Deserialize, Serialize};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Revision {
    pub proof: String,
    pub feedback: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub tutor_color: Option<String>,
    pub problem: String,
    pub draft: String,
    pub reference: String,
    pub strokes: Vec<Vec<[f32; 2]>>,
    #[serde(default)]
    pub pen_colors: Vec<String>,
    pub revisions: Vec<Revision>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            problem: "Prove that the square root of 2 is irrational.".into(),
            tutor_color: None,
            draft: String::new(),
            reference: String::new(),
            strokes: vec![],
            revisions: vec![],
            pen_colors: vec![],
        }
    }
}

impl Session {
    pub(crate) fn without_pages(&self, removed: &std::collections::HashSet<usize>) -> Self {
        let mut next = self.clone();
        next.strokes.clear();
        next.pen_colors.clear();
        for (stroke, color) in self.strokes.iter().zip(&self.pen_colors) {
            for segment in stroke.split(|pt| removed.contains(&(pt[1].floor() as usize))) {
                if !segment.is_empty() {
                    next.strokes.push(segment.to_vec());
                    next.pen_colors.push(color.clone());
                }
            }
        }
        next
    }
}
