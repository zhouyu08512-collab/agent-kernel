use serde::{Deserialize, Serialize};
use studio_seams::{
    CapturePx, CapturePxRect, DesktopLogicalPt, LogicalRect, ModelImgPx, WindowLocalPt,
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CoordSpaceTransform {
    pub display_logical: LogicalRect,
    pub backing_scale: f64,
    pub capture_logical: LogicalRect,
    pub capture_px_width: f64,
    pub capture_px_height: f64,
    pub model_img_width: f64,
    pub model_img_height: f64,
}

impl CoordSpaceTransform {
    pub fn new(
        display_logical: LogicalRect,
        backing_scale: f64,
        crop_logical: Option<LogicalRect>,
        model_img_width: f64,
        model_img_height: f64,
    ) -> Result<Self, &'static str> {
        display_logical.validate()?;
        if !backing_scale.is_finite() || backing_scale <= 0.0 {
            return Err("invalid_backing_scale");
        }
        let capture_logical = match crop_logical {
            Some(crop) => {
                crop.validate()?;
                if !display_logical.contains_rect(&crop) {
                    return Err("crop_rect_outside_display");
                }
                crop
            }
            None => display_logical,
        };
        if !model_img_width.is_finite()
            || !model_img_height.is_finite()
            || model_img_width <= 0.0
            || model_img_height <= 0.0
        {
            return Err("invalid_model_image_size");
        }
        Ok(Self {
            display_logical,
            backing_scale,
            capture_logical,
            capture_px_width: capture_logical.width * backing_scale,
            capture_px_height: capture_logical.height * backing_scale,
            model_img_width,
            model_img_height,
        })
    }

    pub fn logical_to_capture(&self, pt: DesktopLogicalPt) -> Result<CapturePx, &'static str> {
        if !pt.x.is_finite() || !pt.y.is_finite() {
            return Err("point_non_finite");
        }
        if !self.capture_logical.contains_point(pt) {
            return Err("point_outside_capture_logical");
        }
        Ok(CapturePx {
            x: (pt.x - self.capture_logical.x) * self.backing_scale,
            y: (pt.y - self.capture_logical.y) * self.backing_scale,
        })
    }

    pub fn capture_to_logical(&self, px: CapturePx) -> Result<DesktopLogicalPt, &'static str> {
        if !px.x.is_finite() || !px.y.is_finite() {
            return Err("capture_px_non_finite");
        }
        const EPS: f64 = 1e-6;
        if px.x < -EPS
            || px.y < -EPS
            || px.x > self.capture_px_width + EPS
            || px.y > self.capture_px_height + EPS
        {
            return Err("capture_px_out_of_bounds");
        }
        Ok(DesktopLogicalPt {
            x: self.capture_logical.x + px.x / self.backing_scale,
            y: self.capture_logical.y + px.y / self.backing_scale,
        })
    }

    pub fn capture_to_model(&self, px: CapturePx) -> Result<ModelImgPx, &'static str> {
        let _ = self.capture_to_logical(px)?;
        Ok(ModelImgPx {
            x: px.x * (self.model_img_width / self.capture_px_width),
            y: px.y * (self.model_img_height / self.capture_px_height),
        })
    }

    pub fn model_to_capture(&self, pt: ModelImgPx) -> Result<CapturePx, &'static str> {
        if !pt.x.is_finite() || !pt.y.is_finite() {
            return Err("model_px_non_finite");
        }
        const EPS: f64 = 1e-6;
        if pt.x < -EPS
            || pt.y < -EPS
            || pt.x > self.model_img_width + EPS
            || pt.y > self.model_img_height + EPS
        {
            return Err("model_px_out_of_bounds");
        }
        Ok(CapturePx {
            x: pt.x * (self.capture_px_width / self.model_img_width),
            y: pt.y * (self.capture_px_height / self.model_img_height),
        })
    }

    pub fn logical_to_model(&self, pt: DesktopLogicalPt) -> Result<ModelImgPx, &'static str> {
        self.capture_to_model(self.logical_to_capture(pt)?)
    }

    pub fn model_to_logical(&self, pt: ModelImgPx) -> Result<DesktopLogicalPt, &'static str> {
        self.capture_to_logical(self.model_to_capture(pt)?)
    }

    pub fn logical_to_window_local(
        &self,
        pt: DesktopLogicalPt,
        window_origin: DesktopLogicalPt,
    ) -> Result<WindowLocalPt, &'static str> {
        if !pt.x.is_finite()
            || !pt.y.is_finite()
            || !window_origin.x.is_finite()
            || !window_origin.y.is_finite()
        {
            return Err("point_non_finite");
        }
        Ok(WindowLocalPt {
            x: pt.x - window_origin.x,
            y: pt.y - window_origin.y,
        })
    }

    pub fn window_local_to_logical(
        &self,
        pt: WindowLocalPt,
        window_origin: DesktopLogicalPt,
    ) -> Result<DesktopLogicalPt, &'static str> {
        if !pt.x.is_finite()
            || !pt.y.is_finite()
            || !window_origin.x.is_finite()
            || !window_origin.y.is_finite()
        {
            return Err("point_non_finite");
        }
        Ok(DesktopLogicalPt {
            x: window_origin.x + pt.x,
            y: window_origin.y + pt.y,
        })
    }

    pub fn logical_rect_to_capture_px(
        &self,
        rect: LogicalRect,
    ) -> Result<CapturePxRect, &'static str> {
        rect.validate()?;
        if !self.capture_logical.contains_rect(&rect) {
            return Err("roi_outside_capture_logical");
        }
        let x0 = ((rect.x - self.capture_logical.x) * self.backing_scale)
            .round()
            .max(0.0);
        let y0 = ((rect.y - self.capture_logical.y) * self.backing_scale)
            .round()
            .max(0.0);
        let x1 = ((rect.right() - self.capture_logical.x) * self.backing_scale)
            .round()
            .min(self.capture_px_width);
        let y1 = ((rect.bottom() - self.capture_logical.y) * self.backing_scale)
            .round()
            .min(self.capture_px_height);
        if x1 <= x0 || y1 <= y0 {
            return Err("roi_degenerate_capture_px");
        }
        Ok(CapturePxRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }
}
