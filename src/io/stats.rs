//! Dataset band statistics: embedded `STATISTICS_*` tags (unverified precision) or a
//! one-shot top-overview computation (estimated).

use crate::error::AgResult;
use crate::io::CogReader;
use crate::pixel::{ImageData, PixelData};
use ndarray::{Array2, Array3, Axis};
use std::ops::RangeInclusive;

/// How a statistics set was obtained; embedded or sampled values may be approximate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Provenance {
    /// Computed from every valid sample in the supplied domain.
    Exact,
    /// Read from metadata; may contain approximate or inferred fields.
    Embedded,
    /// Computed from a reduced-resolution overview or a subset of samples.
    Estimated,
}

/// Equal-width histogram over `[min, max]`. `counts.len()` is the bin count.
#[derive(Debug, Clone)]
pub struct Histogram {
    /// Lower edge of the first bin, in raw sample units.
    pub min: f64,
    /// Upper edge of the final bin, in raw sample units.
    pub max: f64,
    /// Counts in ascending equal-width bins. Empty or all-zero counts give
    /// [`Self::min`] when querying a quantile; their sum may exceed `u64::MAX`.
    pub counts: Vec<u64>,
}

impl Histogram {
    /// Value at percentile `p` (0..=100) via linear interpolation on the
    /// cumulative count. Robust to the overview-smoothing approximation
    /// of a sampled overview. Empty / degenerate → `min`.
    /// Counts may sum beyond `u64::MAX`; accumulation uses `u128` and only
    /// the interpolation converts to f64. The 100th percentile is the upper
    /// edge of the last nonempty bin, excluding any trailing zero-count bins.
    pub fn quantile(&self, percentile: f64) -> f64 {
        let total: u128 = self.counts.iter().map(|&count| u128::from(count)).sum();
        if total == 0 || self.max <= self.min || self.counts.is_empty() {
            return self.min;
        }
        let target = (percentile / 100.0) * total as f64;
        let bins = self.counts.len();
        let span = self.max - self.min;
        let interpolate = |position: f64| {
            if self.min < 0.0
                && self.max > 0.0
                && !(span * span).is_finite()
                && self.min.is_finite()
                && self.max.is_finite()
            {
                interpolate_wide(self.min..=self.max, bins, position)
            } else if span.is_finite() {
                let fraction = (position / bins as f64).clamp(0.0, 1.0);
                if fraction <= 0.5 {
                    self.min + fraction * span
                } else {
                    self.max - (1.0 - fraction) * span
                }
            } else {
                self.min + position * (span / bins as f64)
            }
        };
        if percentile == 100.0 {
            // Distinct integer totals can round to the same f64 near u64::MAX.
            // Locate the endpoint without losing a small final nonempty bin.
            return self
                .counts
                .iter()
                .rposition(|&count| count != 0)
                .map_or(self.min, |i| interpolate((i + 1) as f64));
        }
        let mut cumulative_count = 0u128;
        for (i, &c) in self.counts.iter().enumerate() {
            let next = cumulative_count + u128::from(c);
            if (next as f64) >= target {
                // Fraction into this bin.
                let into = if c == 0 {
                    0.0
                } else {
                    (target - cumulative_count as f64) / c as f64
                };
                return interpolate(i as f64 + into);
            }
            cumulative_count = next;
        }
        self.max
    }
}

/// Summary of one band's valid raw samples, or values inferred from its metadata.
#[derive(Debug, Clone)]
pub struct BandStats {
    /// Minimum sample or metadata minimum; an empty computed band uses `0.0`.
    pub min: f64,
    /// Maximum sample or metadata maximum; an empty computed band uses `1.0`.
    pub max: f64,
    /// Arithmetic mean, or a metadata fallback estimate.
    pub mean: f64,
    /// Population standard deviation, or a metadata fallback estimate.
    pub stddev: f64,
    /// Sample distribution used for approximate percentile interpolation.
    pub histogram: Histogram,
}

/// Per-band statistics together with their shared provenance.
#[derive(Debug, Clone)]
pub struct DatasetStats {
    /// Band order of the producing operation: embedded metadata follows native
    /// TIFF sample order; sampled statistics follow the decoded image bands,
    /// which may omit Alpha promoted to a validity mask.
    pub bands: Vec<BandStats>,
    /// Whether the values were computed exactly, read from metadata or estimated.
    pub provenance: Provenance,
}

/// Per-band stats from a planar `(bands, H, W)` f64 array, excluding
/// `nodata` and non-finite samples. `bin_count` is the histogram resolution,
/// clamped to at least one bin. An empty band has min/max `0.0`/`1.0`, zero
/// mean and deviation, and zero bin counts.
pub fn band_stats_from_f64(
    samples: &Array3<f64>,
    nodata: Option<f64>,
    bin_count: usize,
) -> Vec<BandStats> {
    band_stats(samples, None, nodata, bin_count)
}

fn band_stats<T: Copy + Into<f64>>(
    samples: &Array3<T>,
    mask: Option<&Array2<bool>>,
    nodata: Option<f64>,
    bin_count: usize,
) -> Vec<BandStats> {
    let bins = bin_count.max(1);
    let is_valid = |&v: &f64| v.is_finite() && Some(v) != nodata;
    samples
        .axis_iter(Axis(0))
        .map(|band| match mask {
            Some(mask) => {
                assert_eq!(
                    band.dim(),
                    mask.dim(),
                    "image mask must match the band grid"
                );
                // Both iterators follow logical pixel order, regardless of strides.
                summarize_band(bins, || {
                    band.iter()
                        .zip(mask.iter())
                        .filter_map(|(&v, &valid)| valid.then_some(v.into()))
                        .filter(is_valid)
                })
            }
            None => summarize_band(bins, || band.iter().map(|&v| v.into()).filter(is_valid)),
        })
        .collect()
}

#[derive(Default)]
struct Moments {
    count: u64,
    mean: f64,
    m2: f64,
}

impl Moments {
    fn push(&mut self, value: f64) {
        self.count += 1;
        let delta = value - self.mean;
        self.mean += delta / self.count as f64;
        self.m2 += delta * (value - self.mean);
    }

    fn stddev(&self) -> f64 {
        (self.m2 / self.count as f64).max(0.0).sqrt()
    }
}

fn count_sample(counts: &mut [u64], position: f64) {
    let bins = counts.len();
    let bin = (position * bins as f64) as usize;
    counts[bin.min(bins - 1)] += 1;
}

fn sum_weight(count: u128) -> f64 {
    0.5 / count.next_power_of_two() as f64
}

fn addition_error(left: f64, right: f64, sum: f64) -> f64 {
    if left.abs() >= right.abs() {
        (left - sum) + right
    } else {
        (right - sum) + left
    }
}

struct WeightedEdge {
    sum: f64,
    product_error: f64,
    sum_error: f64,
    weight: f64,
}

impl WeightedEdge {
    fn new(bounds: RangeInclusive<f64>, bins: usize, position: f64) -> Self {
        let (min, max) = bounds.into_inner();
        let weight = sum_weight(bins as u128);
        let bins = bins as f64;
        let left = (bins - position) * weight;
        let right = position * weight;
        let lower = min * left;
        let upper = max * right;
        let sum = lower + upper;
        Self {
            sum,
            product_error: min.mul_add(left, -lower) + max.mul_add(right, -upper),
            sum_error: addition_error(lower, upper, sum),
            weight: bins * weight,
        }
    }

    fn is_above(&self, sample: f64) -> bool {
        if self.sum == 0.0 && self.product_error == 0.0 && self.sum_error == 0.0 {
            return sample < 0.0;
        }
        let difference = (-sample).mul_add(self.weight, self.sum) + self.product_error;
        difference + self.sum_error > 0.0
    }
}

fn interpolate_wide(bounds: RangeInclusive<f64>, bins: usize, position: f64) -> f64 {
    let min = *bounds.start();
    let max = *bounds.end();
    if position <= 0.0 {
        return min;
    }
    if position >= bins as f64 {
        return max;
    }
    let edge = WeightedEdge::new(bounds, bins, position);
    ((edge.sum + (edge.product_error + edge.sum_error)) / edge.weight).clamp(min, max)
}

fn summarize_band<Samples: Iterator<Item = f64>>(
    bins: usize,
    valid_samples: impl Fn() -> Samples,
) -> BandStats {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut moments = Moments::default();
    for v in valid_samples() {
        min = min.min(v);
        max = max.max(v);
        moments.push(v);
    }
    if moments.count == 0 {
        return BandStats {
            min: 0.0,
            max: 1.0,
            mean: 0.0,
            stddev: 0.0,
            histogram: Histogram {
                min: 0.0,
                max: 1.0,
                counts: vec![0; bins],
            },
        };
    }
    let mut counts = vec![0u64; bins];
    let span = max - min;
    // A rounded mean can hide an overflowing square even when m2 is finite.
    let (mean, stddev) = if (span * span).is_finite()
        && moments.mean.is_finite()
        && moments.m2.is_finite()
    {
        if span == 0.0 {
            counts[0] = moments.count;
        } else {
            for v in valid_samples() {
                count_sample(&mut counts, (v - min) / span);
            }
        }
        (moments.mean, moments.stddev())
    } else {
        let crosses_zero = min < 0.0 && max > 0.0;
        let factor = if span.is_finite() { 1.0 } else { 0.5 };
        let hist_min = min * factor;
        let hist_span = max * factor - hist_min;
        let center = 0.0_f64.clamp(min, max);
        let scale = (max - center).max(center - min);
        let weight = sum_weight(u128::from(moments.count));
        let mut scaled = Moments::default();
        let mut sum = 0.0_f64;
        let mut correction = 0.0;
        let mut tiny_sum = 0.0;
        for v in valid_samples() {
            let position = (v * factor - hist_min) / hist_span;
            if crosses_zero {
                let edge = (position * bins as f64).round() as usize;
                let bin = match edge {
                    0 => 0,
                    edge if edge >= bins => bins - 1,
                    edge if WeightedEdge::new(min..=max, bins, edge as f64).is_above(v) => edge - 1,
                    edge => edge,
                };
                counts[bin] += 1;
            } else {
                count_sample(&mut counts, position);
            }
            let centered = v - center;
            scaled.push(centered / scale);
            let sample = centered * weight;
            if sample.abs() < f64::MIN_POSITIVE {
                tiny_sum += centered;
            } else {
                let next = sum + sample;
                correction += addition_error(sum, sample, next);
                sum = next;
            }
        }
        let count = scaled.count as f64;
        let mean = (sum + correction) / (count * weight) + tiny_sum / count + center;
        let normalized_stddev = scaled.stddev().min(1.0);
        (mean.clamp(min, max), normalized_stddev * scale)
    };
    BandStats {
        min,
        max,
        mean,
        stddev,
        histogram: Histogram { min, max, counts },
    }
}

/// Parse embedded stats from a COG's GDAL_METADATA XML, falling back to
/// TIFF `SMin/SMaxSampleValue`. Returns `None` when neither yields a
/// usable min/max for every band. Histogram bounds come from
/// `STATISTICS_HISTOMIN/HISTOMAX`; `STATISTICS_HISTOBINS` supplies comma- or
/// whitespace-separated counts. Absent or unusable counts produce a single-bin
/// placeholder. `STATISTICS_HISTONUMBINS` is not used; bin count follows the
/// successfully parsed values.
pub fn parse_embedded_stats(
    gdal_metadata: Option<&str>,
    min_sample_values: Option<&[u16]>,
    max_sample_values: Option<&[u16]>,
    band_count: usize,
) -> Option<DatasetStats> {
    fn parse_xml_items(xml: &str) -> Vec<(String, usize, String)> {
        use quick_xml::events::Event;

        let mut reader = quick_xml::Reader::from_str(xml);
        reader.config_mut().trim_text(true);
        let mut out = Vec::new();
        let mut current: Option<(String, usize)> = None;

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) if e.name().as_ref() == b"Item" => {
                    let mut name = String::new();
                    let mut sample = 0usize;
                    for attr in e.attributes().flatten() {
                        let Ok(value) = attr.decode_and_unescape_value(reader.decoder()) else {
                            continue;
                        };
                        match attr.key.as_ref() {
                            b"name" => name = value.into_owned(),
                            b"sample" => sample = value.parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                    current = (!name.is_empty()).then_some((name, sample));
                }
                Ok(Event::Text(e)) => {
                    if let Some((name, sample)) = current.take() {
                        if let Ok(value) = e.decode() {
                            out.push((name, sample, value.trim().to_string()));
                        }
                    }
                }
                Ok(Event::End(e)) if e.name().as_ref() == b"Item" => {
                    current = None;
                }
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
        }
        out
    }

    let parsed = gdal_metadata.map(parse_xml_items).unwrap_or_default();
    let get = |name: &str, b: usize| -> Option<f64> {
        parsed
            .iter()
            .find(|(n, s, _)| n == name && *s == b)
            .and_then(|(_, _, v)| v.parse::<f64>().ok())
    };

    let mut out = Vec::with_capacity(band_count);
    for b in 0..band_count {
        let min = get("STATISTICS_MINIMUM", b)
            .or_else(|| min_sample_values.and_then(|s| s.get(b)).map(|&x| x as f64))?;
        let max = get("STATISTICS_MAXIMUM", b)
            .or_else(|| max_sample_values.and_then(|s| s.get(b)).map(|&x| x as f64))?;
        let mean = get("STATISTICS_MEAN", b).unwrap_or_else(|| min.midpoint(max));
        let stddev = get("STATISTICS_STDDEV", b).unwrap_or_else(|| {
            let span = max - min;
            if span.is_infinite() {
                max * 0.25 - min * 0.25
            } else {
                span * 0.25
            }
        });
        let histogram = {
            let hist_min = get("STATISTICS_HISTOMIN", b).unwrap_or(min);
            let hist_max = get("STATISTICS_HISTOMAX", b).unwrap_or(max);
            let counts: Vec<u64> = parsed
                .iter()
                .find(|(n, s, _)| n == "STATISTICS_HISTOBINS" && *s == b)
                .map(|(_, _, v)| {
                    v.split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|t| !t.is_empty())
                        .filter_map(|t| t.parse::<u64>().ok())
                        .collect()
                })
                .filter(|c: &Vec<u64>| !c.is_empty())
                .unwrap_or_else(|| vec![1]);
            Histogram {
                min: hist_min,
                max: hist_max,
                counts,
            }
        };
        out.push(BandStats {
            min,
            max,
            mean,
            stddev,
            histogram,
        });
    }
    Some(DatasetStats {
        bands: out,
        provenance: Provenance::Embedded,
    })
}

const HIST_BINS: usize = 256;

/// Statistics over the same valid samples carried by an image.
pub(crate) fn band_stats_from_image(image: &ImageData, bin_count: usize) -> Vec<BandStats> {
    let mask = image.mask.as_ref();
    let nodata = image.nodata;
    match &image.pixels {
        PixelData::U8(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::U16(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::I16(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::U32(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::I32(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::F32(samples) => band_stats(samples, mask, nodata, bin_count),
        PixelData::F64(samples) => band_stats(samples, mask, nodata, bin_count),
    }
}

/// Read embedded `STATISTICS_*` tags or estimate statistics from the smallest
/// overview. Embedded values retain native TIFF band order; estimates follow
/// [`CogReader::read_window`] output band order and its mask semantics.
///
/// Returns `Ok(None)` when no complete embedded statistics are available and
/// the COG has no overview, or the smallest overview exceeds 16,777,216 pixels.
/// Sampled statistics use the reader's CPU limiter and working-memory budget.
///
/// # Errors
/// Propagates metadata, I/O, decoding, window-limit and resource-limit errors.
/// When called inside a request, its cancellation and deadline also apply.
pub async fn load_dataset_stats(reader: &CogReader) -> AgResult<Option<DatasetStats>> {
    // 1) Embedded metadata path: tags on the full-res IFD. Scope the IFD
    //    borrow so it ends before the later `read_window` call.
    {
        let ifd = reader.data_ifd(0)?;
        let bands = ifd.samples_per_pixel() as usize;
        if let Some(exact) = parse_embedded_stats(
            ifd.gdal_metadata(),
            ifd.min_sample_value(),
            ifd.max_sample_value(),
            bands,
        ) {
            return Ok(Some(exact));
        }
    }

    // 2) Estimated path: read the highest overview in full.
    let coarsest_level = reader.level_count().saturating_sub(1);
    if coarsest_level == 0 {
        return Ok(None);
    }
    let (w, h) = reader.level_dimensions(coarsest_level)?;
    // Estimated path must stay a small read (spec: ≈ top overview only).
    // If the only/highest overview is unexpectedly large, skip rather than
    // spike memory; caller falls back to stretch::fallback_rescale.
    const MAX_OVERVIEW_PIXELS: u64 = 16 * 1024 * 1024;
    if w as u64 * h as u64 > MAX_OVERVIEW_PIXELS {
        return Ok(None);
    }
    let band_count = u64::from(reader.data_ifd(coarsest_level)?.samples_per_pixel());
    let estimated_bytes = u64::from(w)
        .checked_mul(u64::from(h))
        .and_then(|n| n.checked_mul(band_count.saturating_mul(16).saturating_add(2)))
        .ok_or_else(|| {
            crate::error::AgError::ResourceLimit("statistics work estimate overflow".into())
        })?;
    let work = reader.work_budget().try_reserve(estimated_bytes)?;
    let img = reader
        .read_window(coarsest_level, 0, 0, w as u64, h as u64)
        .await?;
    let permit = reader.cpu_limiter().acquire().await?;
    let request = crate::request::RequestContext::current();
    let stats = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _work = work;
        crate::request::RequestContext::run_blocking(request.as_ref(), || {
            Ok(band_stats_from_image(&img, HIST_BINS))
        })
    })
    .await
    .map_err(|e| crate::error::AgError::Warp(format!("statistics task: {e}")))??;
    Ok(Some(DatasetStats {
        bands: stats,
        provenance: Provenance::Estimated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantile_linear_interpolates() {
        // 4 bins over [0,4], 10 counts each. p=50 → midpoint = 2.0.
        let h = Histogram {
            min: 0.0,
            max: 4.0,
            counts: vec![10, 10, 10, 10],
        };
        assert!((h.quantile(50.0) - 2.0).abs() < 1e-9);
        assert!((h.quantile(0.0) - 0.0).abs() < 1e-9);
        assert!((h.quantile(100.0) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn quantile_accumulates_public_counts_beyond_u64() {
        let h = Histogram {
            min: 0.0,
            max: 4.0,
            counts: vec![u64::MAX; 4],
        };
        for (percentile, expected) in [
            (0.0, 0.0),
            (25.0, 1.0),
            (50.0, 2.0),
            (75.0, 3.0),
            (100.0, 4.0),
        ] {
            assert!((h.quantile(percentile) - expected).abs() < 1e-9);
        }
    }

    #[test]
    fn quantile_interpolates_when_the_span_overflows() {
        let bound = f64::MAX;
        for (counts, expected) in [
            (vec![1, 1], [-1.0, 0.0, 1.0]),
            (vec![u64::MAX, u64::MAX, 1, 0], [-1.0, -0.5, 0.5]),
        ] {
            let histogram = Histogram {
                min: -bound,
                max: bound,
                counts,
            };
            for (percentile, expected) in [0.0, 50.0, 100.0].into_iter().zip(expected) {
                let actual = histogram.quantile(percentile) / bound;
                assert!(
                    (actual - expected).abs() <= f64::EPSILON,
                    "p{percentile}: expected {expected} × f64::MAX, got {actual} × f64::MAX"
                );
            }
        }
    }

    #[test]
    fn quantile_returns_the_upper_endpoint_without_rounding_overflow() {
        let histogram = Histogram {
            min: 3.0 * 2.0_f64.powi(970),
            max: f64::MAX,
            counts: vec![1],
        };
        assert_eq!(histogram.quantile(100.0), f64::MAX);
    }

    #[test]
    fn quantile_interpolates_a_zero_edge_between_asymmetric_extremes() {
        for bound in [f64::MAX, 1e200] {
            let histogram = Histogram {
                min: -bound,
                max: bound * 0.5,
                counts: vec![0, 1, 0],
            };
            assert_eq!(histogram.quantile(100.0), 0.0);
        }
    }

    #[test]
    fn quantile_retains_the_residual_between_extreme_endpoints() {
        let bound = 2.0_f64.powi(800);
        let histogram = Histogram {
            min: -bound.next_up(),
            max: (1.5 * bound).next_up().next_up(),
            counts: vec![0, 1, 0, 0, 0],
        };
        assert_eq!(histogram.quantile(100.0), 2.0_f64.powi(748) / 5.0);
    }

    #[test]
    fn quantile_handles_embedded_counts_beyond_u64() {
        let xml = r#"<GDALMetadata>
<Item name="STATISTICS_MINIMUM" sample="0">0</Item>
<Item name="STATISTICS_MAXIMUM" sample="0">1</Item>
<Item name="STATISTICS_HISTOMIN" sample="0">0</Item>
<Item name="STATISTICS_HISTOMAX" sample="0">1</Item>
<Item name="STATISTICS_HISTONUMBINS" sample="0">2</Item>
<Item name="STATISTICS_HISTOBINS" sample="0">18446744073709551615,1</Item>
</GDALMetadata>"#;
        let stats = parse_embedded_stats(Some(xml), None, None, 1).unwrap();
        assert_eq!(stats.bands[0].histogram.counts, vec![u64::MAX, 1]);
        assert!((stats.bands[0].histogram.quantile(50.0) - 0.25).abs() < 1e-9);
        assert_eq!(stats.bands[0].histogram.quantile(100.0), 1.0);
    }

    #[test]
    fn quantile_upper_endpoint_keeps_small_counts_and_excludes_empty_tail() {
        for counts in [
            vec![u64::MAX, 1],
            vec![1, u64::MAX],
            vec![u64::MAX, 1, 0],
            vec![1, u64::MAX, 0, 0],
            vec![1, 1, 0],
        ] {
            let histogram = Histogram {
                min: 0.0,
                max: counts.len() as f64,
                counts,
            };
            assert_eq!(histogram.quantile(100.0), 2.0);
        }
    }

    #[test]
    fn quantile_skewed() {
        // Mass concentrated in first bin: p=2 stays near min.
        let h = Histogram {
            min: 0.0,
            max: 100.0,
            counts: vec![98, 1, 1, 0],
        };
        assert!(h.quantile(2.0) < 25.0);
        assert!(h.quantile(98.0) >= 25.0);
    }

    #[test]
    fn quantile_degenerate_returns_min() {
        let h = Histogram {
            min: 5.0,
            max: 5.0,
            counts: vec![0, 0],
        };
        assert_eq!(h.quantile(50.0), 5.0);
    }

    #[test]
    fn band_stats_keep_samples_close_to_nodata() {
        let values = ndarray::array![[[0., 5e-10, 2e-9]]];
        let stats = &band_stats_from_f64(&values, Some(0.), 2)[0];
        assert_eq!(stats.min, 5e-10);
        assert_eq!(stats.histogram.counts, [1, 1]);
        assert!((stats.mean - 1.25e-9).abs() < 1e-24);
    }

    #[test]
    fn tiny_nonconstant_ranges_use_the_full_histogram() {
        for (lo, hi) in [(0., 1e-13), (-1e-13, 0.), (0., f64::from_bits(1))] {
            let values = ndarray::array![[[lo, hi]]];
            let h = &band_stats_from_f64(&values, None, 2)[0].histogram;
            assert_eq!(h.counts, [1, 1]);
            assert_eq!(h.quantile(100.), hi);
        }
    }

    #[test]
    fn band_stats_from_f64_excludes_nodata() {
        use ndarray::Array3;
        // 1 band, 1x4: values 0(nodata), 2, 4, 6 → over {2,4,6}.
        let arr = Array3::from_shape_vec((1, 1, 4), vec![0.0, 2.0, 4.0, 6.0]).unwrap();
        let s = band_stats_from_f64(&arr, Some(0.0), 8);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].min, 2.0);
        assert_eq!(s[0].max, 6.0);
        assert!((s[0].mean - 4.0).abs() < 1e-9);
        // population stddev of {2,4,6} = sqrt(8/3) ≈ 1.6329931619
        assert!((s[0].stddev - (8.0_f64 / 3.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn band_stats_from_f64_handles_all_nodata() {
        use ndarray::Array3;
        let arr = Array3::from_shape_vec((1, 1, 2), vec![0.0, 0.0]).unwrap();
        let s = band_stats_from_f64(&arr, Some(0.0), 4);
        assert_eq!(s[0].min, 0.0);
        assert_eq!(s[0].max, 1.0);
        assert_eq!((s[0].mean, s[0].stddev), (0.0, 0.0));
        assert_eq!(s[0].histogram.counts, [0; 4]);
    }

    #[test]
    fn band_stats_from_f64_handles_opposite_extremes_in_both_orders() {
        for bound in [1e308, f64::MAX] {
            let samples = ndarray::array![[[-bound, bound]], [[bound, -bound]]];
            for band in band_stats_from_f64(&samples, None, 2) {
                assert_eq!((band.min, band.max, band.mean), (-bound, bound, 0.0));
                assert_eq!(band.stddev, bound);
                assert_eq!(band.histogram.counts, [1, 1]);
            }
        }
    }

    #[test]
    fn band_stats_from_f64_cancels_balanced_extremes_in_the_mean() {
        let max = f64::MAX;
        let samples = ndarray::array![
            [[max, max, -max, -max, max, -max]],
            [[-max, -max, max, max, -max, max]]
        ];
        for band in band_stats_from_f64(&samples, None, 2) {
            assert_eq!(band.mean, 0.0);
            assert!((band.stddev / max - 1.0).abs() <= f64::EPSILON);
            assert_eq!(band.histogram.counts, [3, 3]);
        }
    }

    #[test]
    fn band_stats_from_f64_retains_the_mean_when_extremes_cancel() {
        let unit = 2.0_f64.powi(1000);
        let tiny = f64::from_bits(1);
        let samples = ndarray::array![
            [[3.0 * unit, -unit, -2.0 * unit]],
            [[-2.0 * unit, -unit, 3.0 * unit]],
            [[1e308, 1.0, -1e308]],
            [[-1e308, 1.0, 1e308]],
            [[1e200, -1e200, 1e-200]],
            [[1e-200, -1e200, 1e200]],
            [[1e200, -1e200, 3.0 * tiny]],
            [[-3.0 * tiny, 1e200, -1e200]]
        ];
        let means: Vec<_> = band_stats_from_f64(&samples, None, 2)
            .into_iter()
            .map(|band| band.mean)
            .collect();
        assert_eq!(
            means,
            [
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1e-200 / 3.0,
                1e-200 / 3.0,
                tiny,
                -tiny
            ]
        );
    }

    #[test]
    fn band_stats_from_f64_bins_near_zero_when_moments_overflow() {
        for max in [f64::MAX, 1e200] {
            for (min, upper, expected) in [
                (-max, max, vec![2, 1]),
                (-max * 0.5, max, vec![2, 0, 1]),
                (-max, max * 0.5, vec![1, 1, 1]),
            ] {
                let samples = ndarray::array![[[min, -1.0, upper]]];
                let band = &band_stats_from_f64(&samples, None, expected.len())[0];
                assert_eq!(band.histogram.counts, expected);
                assert!(band.histogram.quantile(50.0) < 0.0);
            }
        }
    }

    #[test]
    fn band_stats_from_f64_bins_against_unrounded_extreme_edges() {
        let bound = 2.0_f64.powi(600);
        let samples = ndarray::array![[[-bound, -0.8 * bound, bound]]];
        let stats = band_stats_from_f64(&samples, None, 10);
        assert_eq!(stats[0].histogram.counts, [2, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

        let bound = 2.0_f64.powi(800);
        let samples = ndarray::array![[[-bound.next_up(), 0.0, (1.5 * bound).next_up().next_up()]]];
        let stats = band_stats_from_f64(&samples, None, 5);
        assert_eq!(stats[0].histogram.counts, [1, 1, 0, 0, 1]);

        let samples = ndarray::array![[[-bound, -f64::from_bits(1), bound]]];
        let stats = band_stats_from_f64(&samples, None, 2);
        assert_eq!(stats[0].histogram.counts, [2, 1]);

        let bound = ((1_u64 << 50) + 1) as f64 * 2.0_f64.powi(550);
        let samples = ndarray::array![[[-5.0 * bound, -3.0 * bound, 1e-200]]];
        let stats = band_stats_from_f64(&samples, None, 5);
        assert_eq!(stats[0].histogram.counts, [1, 1, 0, 0, 1]);
    }

    #[test]
    fn band_stats_from_f64_recovers_overflowing_second_moments() {
        for (max, repeats) in [(1e200, 1), (1e154, 4)] {
            let values = [0.0, max].repeat(repeats);
            let samples = Array3::from_shape_vec((1, 1, values.len()), values)
                .expect("the row width matches the value count");
            let band = &band_stats_from_f64(&samples, None, 2)[0];
            let expected = max * 0.5;
            assert!((band.mean / expected - 1.0).abs() <= f64::EPSILON);
            assert!(
                (band.stddev / expected - 1.0).abs() <= f64::EPSILON,
                "expected stddev {expected:e}, got {:e}",
                band.stddev
            );
            assert_eq!(band.histogram.counts, [repeats as u64; 2]);
        }
    }

    #[test]
    fn band_stats_from_f64_preserves_extreme_constants() {
        let max = f64::MAX;
        let samples = ndarray::array![[[max, max]], [[-max, -max]]];
        for (band, value) in band_stats_from_f64(&samples, None, 2)
            .iter()
            .zip([max, -max])
        {
            assert_eq!(
                (band.min, band.max, band.mean, band.stddev),
                (value, value, value, 0.0)
            );
            assert_eq!(band.histogram.counts, [2, 0]);
        }
    }

    #[test]
    fn variance_retains_adjacent_values_near_the_f64_limit() {
        let max = f64::MAX;
        let adjacent = max.next_down();
        let samples = ndarray::array![
            [[max, adjacent]],
            [[adjacent, max]],
            [[-max, -adjacent]],
            [[-adjacent, -max]]
        ];
        let expected = (max - adjacent) * 0.5;
        for (band, mean) in band_stats_from_f64(&samples, None, 2)
            .iter()
            .zip([adjacent, adjacent, -adjacent, -adjacent])
        {
            assert_eq!(band.mean, mean);
            assert_eq!(band.stddev, expected);
            assert_eq!(band.histogram.counts, [1, 1]);
        }
    }

    #[test]
    fn nan_nodata_retains_finite_samples() {
        let arr = Array3::from_shape_vec((1, 1, 4), vec![10.0, 20.0, 30.0, f64::NAN]).unwrap();
        let s = band_stats_from_f64(&arr, Some(f64::NAN), 4);
        assert_eq!((s[0].min, s[0].max, s[0].mean), (10.0, 30.0, 20.0));
        assert_eq!(s[0].histogram.counts.iter().sum::<u64>(), 3);
    }

    #[test]
    fn image_stats_exclude_masked_outliers() {
        let image = crate::pixel::ImageData {
            pixels: crate::pixel::PixelData::F64(
                Array3::from_shape_vec((1, 1, 3), vec![10.0, 20.0, 9999.0]).unwrap(),
            ),
            mask: Some(ndarray::array![[true, true, false]]),
            bbox: crate::bounds::Bbox::new(0.0, 0.0, 3.0, 1.0),
            crs: crate::crs::Crs::epsg(4326),
            transform: crate::bounds::GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 1.0, 0.0, -1.0]),
            nodata: None,
        };
        let stats = band_stats_from_image(&image, 4);
        assert_eq!(
            (stats[0].min, stats[0].max, stats[0].mean),
            (10.0, 20.0, 15.0)
        );
        assert_eq!(stats[0].histogram.counts.iter().sum::<u64>(), 2);
    }

    #[test]
    fn masked_stats_do_not_mutate_borrowed_strided_f64_pixels() {
        let pixels = ndarray::array![[[1.0, 9999.0], [3.0, 5.0]]].permuted_axes([0, 2, 1]);
        let image = crate::pixel::ImageData {
            pixels: crate::pixel::PixelData::F64(pixels),
            mask: Some(ndarray::array![[true, true], [false, true]]),
            bbox: crate::bounds::Bbox::new(0.0, 0.0, 2.0, 2.0),
            crs: crate::crs::Crs::epsg(4326),
            transform: crate::bounds::GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 2.0, 0.0, -1.0]),
            nodata: None,
        };
        let stats = band_stats_from_image(&image, 4);
        assert_eq!((stats[0].min, stats[0].max, stats[0].mean), (1.0, 5.0, 3.0));
        assert_eq!(stats[0].histogram.counts.iter().sum::<u64>(), 3);
        assert_eq!(image.pixels.as_f64()[[0, 1, 0]], 9999.0);
    }

    #[test]
    fn masked_image_statistics_use_logical_order_for_every_pixel_type() {
        use ndarray::{array, s};

        let samples =
            array![[[1, 7, 255], [3, 5, 9]], [[11, 7, 254], [15, 19, 25]]].permuted_axes([0, 2, 1]);
        let mask = array![[false, true], [true, true], [true, true]].slice_move(s![..;-1, ..]);
        for pixels in [
            PixelData::U8(samples.mapv(|v| v as u8)),
            PixelData::U16(samples.mapv(|v| v as u16)),
            PixelData::I16(samples.mapv(|v| v as i16)),
            PixelData::U32(samples.mapv(|v| v as u32)),
            PixelData::I32(samples.clone()),
            PixelData::F32(samples.mapv(|v| v as f32)),
            PixelData::F64(samples.mapv(f64::from)),
        ] {
            let image = ImageData {
                pixels,
                mask: Some(mask.clone()),
                bbox: crate::bounds::Bbox::new(0.0, 0.0, 2.0, 3.0),
                crs: crate::crs::Crs::epsg(4326),
                transform: crate::bounds::GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 3.0, 0.0, -1.0]),
                nodata: Some(7.0),
            };
            let stats = band_stats_from_image(&image, 4);
            assert_eq!(stats.len(), 2);
            for (band, expected) in stats.iter().zip([(1.0, 9.0, 4.5), (11.0, 25.0, 17.5)]) {
                assert_eq!((band.min, band.max, band.mean), expected);
                assert_eq!(band.histogram.counts, [1, 1, 1, 1]);
            }
        }
    }

    #[test]
    fn masked_stats_retain_valid_strided_extremes() {
        use ndarray::{array, s};

        let bound = f64::MAX;
        let pixels = array![[
            [-bound, bound / 2.0, f64::NAN],
            [bound, bound, -bound / 2.0]
        ]]
        .permuted_axes([0, 2, 1]);
        let mask = array![[true, false], [true, true], [true, true]].slice_move(s![..;-1, ..]);
        let image = ImageData {
            pixels: PixelData::F64(pixels),
            mask: Some(mask),
            bbox: crate::bounds::Bbox::new(0.0, 0.0, 2.0, 3.0),
            crs: crate::crs::Crs::epsg(4326),
            transform: crate::bounds::GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 3.0, 0.0, -1.0]),
            nodata: Some(bound / 2.0),
        };
        let band = &band_stats_from_image(&image, 4)[0];
        assert_eq!((band.min, band.max), (-bound, bound));
        assert!((band.mean / bound - 1.0 / 3.0).abs() <= f64::EPSILON);
        assert!((band.stddev / bound - (8.0_f64 / 9.0).sqrt()).abs() <= f64::EPSILON);
        assert_eq!(band.histogram.counts, [1, 0, 0, 2]);
        assert_eq!(image.pixels.as_f64()[[0, 2, 1]], -bound / 2.0);
        assert!(!image.mask.as_ref().expect("the image includes a mask")[[2, 1]]);
    }

    #[test]
    fn variance_retains_small_spread_at_large_offset() {
        let arr = Array3::from_shape_vec((1, 1, 3), vec![1e12, 1e12 + 2.0, 1e12 + 4.0]).unwrap();
        let s = band_stats_from_f64(&arr, None, 4);
        assert!((s[0].stddev - (8.0_f64 / 3.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn parses_gdal_metadata_per_band() {
        let xml = r#"<GDALMetadata>
<Item name="STATISTICS_MINIMUM" sample="0">79</Item>
<Item name="STATISTICS_MAXIMUM" sample="0">1896</Item>
<Item name="STATISTICS_MEAN" sample="0">565</Item>
<Item name="STATISTICS_STDDEV" sample="0">45</Item>
<Item name="STATISTICS_MINIMUM" sample="1">74</Item>
<Item name="STATISTICS_MAXIMUM" sample="1">2213</Item>
</GDALMetadata>"#;
        let s = parse_embedded_stats(Some(xml), None, None, 2).unwrap();
        assert_eq!(s.provenance, Provenance::Embedded);
        assert_eq!(s.bands[0].min, 79.0);
        assert_eq!(s.bands[0].max, 1896.0);
        assert_eq!(s.bands[0].mean, 565.0);
        assert_eq!(s.bands[1].min, 74.0);
        // band 1 has no MEAN tag → midpoint fallback
        assert!((s.bands[1].mean - (74.0 + 2213.0) / 2.0).abs() < 1e-9);
    }

    #[test]
    fn embedded_stats_infer_extreme_fields_and_keep_explicit_values() {
        let xml = r#"<GDALMetadata>
<Item name="STATISTICS_MINIMUM" sample="0">-1e308</Item>
<Item name="STATISTICS_MAXIMUM" sample="0">1e308</Item>
<Item name="STATISTICS_MINIMUM" sample="1">1e308</Item>
<Item name="STATISTICS_MAXIMUM" sample="1">1.5e308</Item>
<Item name="STATISTICS_MINIMUM" sample="2">-1e308</Item>
<Item name="STATISTICS_MAXIMUM" sample="2">1e308</Item>
<Item name="STATISTICS_MEAN" sample="2">4</Item>
<Item name="STATISTICS_STDDEV" sample="2">8</Item>
</GDALMetadata>"#;
        let stats = parse_embedded_stats(Some(xml), None, None, 3)
            .expect("all three bands have embedded bounds");
        assert_eq!(stats.provenance, Provenance::Embedded);
        assert_eq!((stats.bands[0].mean, stats.bands[0].stddev), (0.0, 5e307));
        assert_eq!(stats.bands[1].mean, 1.25e308);
        assert_eq!((stats.bands[2].mean, stats.bands[2].stddev), (4.0, 8.0));
    }

    #[test]
    fn falls_back_to_sminmax_then_none() {
        // No XML, but SMin/SMax tags present.
        let s = parse_embedded_stats(None, Some(&[10, 20]), Some(&[100, 200]), 2).unwrap();
        assert_eq!(s.bands[0].min, 10.0);
        assert_eq!(s.bands[1].max, 200.0);
        // Nothing at all → None.
        assert!(parse_embedded_stats(None, None, None, 1).is_none());
        // Malformed XML → None (no usable min/max).
        assert!(parse_embedded_stats(Some("<not xml"), None, None, 1).is_none());
    }

    #[test]
    fn inferred_embedded_fields_are_not_claimed_exact() {
        let stats = parse_embedded_stats(None, Some(&[10]), Some(&[100]), 1).unwrap();
        assert_ne!(stats.provenance, Provenance::Exact);
    }

    // Exercises the estimated (overview) path against a local fixture.
    // Ignored by default: requires a multi-overview UInt16 COG on disk.
    #[tokio::test]
    #[ignore = "requires local data/SVN3-..._cog.tif"]
    async fn estimated_stats_from_overview() {
        use object_store::local::LocalFileSystem;
        use std::sync::Arc;

        let fs = Arc::new(LocalFileSystem::new_with_prefix(".").unwrap());
        let reader = crate::io::CogReader::open_object_store(
            fs,
            "data/SVN3-01_20250814_L2D0000203064_01_6112500050210001-FUS_3857_cog.tif",
        )
        .await
        .unwrap();
        let s = load_dataset_stats(&reader).await.unwrap().unwrap();
        assert_eq!(s.provenance, Provenance::Estimated);
        assert_eq!(s.bands.len(), 3);
        assert!(s.bands[0].min >= 0.0 && s.bands[0].max < 65535.0);
        assert!(s.bands[0].max > s.bands[0].min);
    }
}
