//! Where a picture lies in the panel: its scale and its offset from the middle.

pub const MIN: f32 = 0.02;
pub const MAX: f32 = 32.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// `None`: as large as fits.
    pub scale: Option<f32>,
    /// From the middle of the panel to the middle of the picture.
    pub x: f32,
    pub y: f32,
}

impl Place {
    pub const FIT: Place = Place { scale: None, x: 0., y: 0. };

    pub fn at(scale: f32) -> Place {
        Place { scale: Some(scale), x: 0., y: 0. }
    }
}

/// A picture and the space it has.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    /// The picture at 100%.
    pub size: (f32, f32),
    pub room: (f32, f32),
    /// It may be drawn larger than it is to fill the room (a drawing stays sharp, a photo does not).
    pub grow: bool,
}

impl Fit {
    /// The scale at which the picture fits.
    pub fn scale(&self) -> f32 {
        let fits = (self.room.0 / self.size.0.max(1.)).min(self.room.1 / self.size.1.max(1.));
        fits.clamp(MIN, if self.grow { MAX } else { 1. })
    }
}

/// Zooms by `factor`, keeping the spot under `at` (from the middle of the panel) where it is.
pub fn zoom(place: Place, factor: f32, at: (f32, f32), f: Fit) -> Place {
    let old = place.scale.unwrap_or_else(|| f.scale());
    let new = (old * factor).clamp(MIN.min(old), MAX);
    let k = new / old;
    let moved = Place { scale: Some(new), x: at.0 - (at.0 - place.x) * k, y: at.1 - (at.1 - place.y) * k };
    keep_in_view(moved, f)
}

/// No further than the picture's edge reaching the panel's: a picture that fits stays in the middle.
pub fn keep_in_view(place: Place, f: Fit) -> Place {
    let Some(s) = place.scale else { return Place::FIT };
    let limit = |size: f32, room: f32| ((size * s - room) / 2.).max(0.);
    let (lx, ly) = (limit(f.size.0, f.room.0), limit(f.size.1, f.room.1));
    Place { scale: place.scale, x: place.x.clamp(-lx, lx), y: place.y.clamp(-ly, ly) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: (f32, f32)) -> Fit {
        Fit { size, room: (100., 100.), grow: false }
    }

    #[test]
    fn only_a_drawing_grows_to_fit() {
        assert_eq!(f((200., 100.)).scale(), 0.5);
        assert_eq!(f((10., 10.)).scale(), 1.);
        assert_eq!(Fit { grow: true, ..f((10., 10.)) }.scale(), 10.);
    }

    #[test]
    fn the_spot_under_the_pointer_stays() {
        let p = zoom(Place::at(1.), 2., (30., -10.), f((1000., 1000.)));
        assert_eq!(p, Place { scale: Some(2.), x: -30., y: 10. });
    }

    #[test]
    fn a_small_picture_stays_in_the_middle() {
        let p = zoom(Place::FIT, 1.5, (40., 40.), f((10., 10.)));
        assert_eq!(p, Place { scale: Some(1.5), x: 0., y: 0. });
        assert_eq!(keep_in_view(Place { scale: Some(1.), x: 900., y: 0. }, f((300., 50.))).x, 100.);
    }

    #[test]
    fn a_tiny_fit_can_still_zoom() {
        assert_eq!(zoom(Place::FIT, 0.5, (0., 0.), f((100_000., 10.))).scale, Some(MIN));
    }
}
