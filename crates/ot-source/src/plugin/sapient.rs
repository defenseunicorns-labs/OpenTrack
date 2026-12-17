//! SAPIENT (BSI Flex 335 v2.0) as a codec plugin, on the
//! `ot-sapient` decoder. SAPIENT is a NATO-standard protobuf schema for
//! sensor data exchange. Messages are framed on TCP with a 4-byte little-endian
//! length prefix (matching `sapient-rs`'s `utils::send`/`utils::read` helpers);
//! over MQTT each published message carries the raw protobuf payload.
//!
//! See [`ot_sapient`] for the underlying decoder.

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::{Kind, Manifest, OptionKind, Plugin, PluginDecoder, PluginOption};
use crate::frame::{DEFAULT_MAX_FRAME, Endian, Framing, PrefixWidth};

mod origin;

pub struct Sapient {
    manifest: Manifest,
}

impl Sapient {
    pub fn new() -> Self {
        let framing = Some(Framing::LengthPrefix {
            width: PrefixWidth::U32,
            endian: Endian::Little,
            max_len: DEFAULT_MAX_FRAME,
        });
        let manifest = Manifest {
            name: "sapient".into(),
            version: ot_sapient::VERSION.into(),
            description: "SAPIENT (BSI Flex 335 v2.0): protobuf messages decoded via prost-reflect"
                .into(),
            kinds: vec![Kind::Codec],
            options: vec![
                PluginOption {
                    name: "resolve_bearing_origin".into(),
                    label: "Resolve bearing origin from status reports".into(),
                    help: "Match each bearing to the reporting node's position at detection time.".into(),
                    kind: OptionKind::Bool { default: false },
                },
                PluginOption {
                    name: "max_position_gap_secs".into(),
                    label: "Maximum position interval".into(),
                    help: "Interpolate between positions up to this interval apart. Zero requires matching timestamps.".into(),
                    kind: OptionKind::Number {
                        default: Some(0.0),
                        unit: "s".into(),
                        min: Some(0.0),
                    },
                },
                PluginOption {
                    name: "position_error_is_one_sigma".into(),
                    label: "Treat reported position error as one sigma".into(),
                    help: "Enable only when this sensor's error convention is known. BSI Flex 335 does not define a confidence level for location errors.".into(),
                    kind: OptionKind::Bool { default: false },
                },
                PluginOption {
                    name: "bearing_error_is_one_sigma".into(),
                    label: "Treat reported bearing error as one sigma".into(),
                    help: "Enable only when this sensor's angular and range error convention is known. BSI Flex 335 does not define a confidence level.".into(),
                    kind: OptionKind::Bool { default: false },
                },
                PluginOption {
                    name: "bearing_error_angle_units".into(),
                    label: "Bearing error angle units".into(),
                    help: "Table 7 states radians for angular errors; choose coordinate_system for a sensor that reports them in its declared angle units.".into(),
                    kind: OptionKind::Choice {
                        choices: vec!["radians".into(), "coordinate_system".into()],
                        default: "radians".into(),
                    },
                },
                PluginOption {
                    name: "bearing_error_range_units".into(),
                    label: "Bearing range error units".into(),
                    help: "Table 7 states metres for range error; choose coordinate_system for a sensor that reports it in its declared range units.".into(),
                    kind: OptionKind::Choice {
                        choices: vec!["metres".into(), "coordinate_system".into()],
                        default: "metres".into(),
                    },
                },
            ],
            framing,
        };
        Self { manifest }
    }
}

impl Default for Sapient {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for Sapient {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn decoder(&self, options: &Value) -> Result<Box<dyn PluginDecoder>, String> {
        let options: origin::Options = if options.is_null() {
            origin::Options::default()
        } else {
            serde_json::from_value(options.clone()).map_err(|e| format!("sapient options: {e}"))?
        };
        if options.max_position_gap_secs > 300 {
            return Err("sapient max_position_gap_secs must be at most 300".into());
        }
        let inner = ot_sapient::Decoder::new().map_err(|e| format!("sapient init: {e}"))?;
        let origins = options
            .resolve_bearing_origin
            .then(|| origin::Resolver::new(&options));
        Ok(Box::new(Decoder {
            inner,
            origins,
            position_error_is_one_sigma: options.position_error_is_one_sigma,
            bearing_error_is_one_sigma: options.bearing_error_is_one_sigma,
            bearing_error_angle_units: options.bearing_error_angle_units,
            bearing_error_range_units: options.bearing_error_range_units,
        }))
    }
}

struct Decoder {
    inner: ot_sapient::Decoder,
    origins: Option<origin::Resolver>,
    position_error_is_one_sigma: bool,
    bearing_error_is_one_sigma: bool,
    bearing_error_angle_units: origin::BearingErrorAngleUnits,
    bearing_error_range_units: origin::BearingErrorRangeUnits,
}

impl PluginDecoder for Decoder {
    fn decode(&mut self, bytes: &[u8], received_at: DateTime<Utc>) -> Result<Vec<Value>, String> {
        let mut records = self.inner.decode(bytes).map_err(|e| e.to_string())?;
        for record in &mut records {
            attach_position_error(record, self.position_error_is_one_sigma);
            attach_bearing_error(
                record,
                self.bearing_error_is_one_sigma,
                self.bearing_error_angle_units,
                self.bearing_error_range_units,
            );
            attach_velocity_error(record);
        }
        let Some(origins) = self.origins.as_mut() else {
            return Ok(records);
        };
        origins.expire(received_at, false);
        let mut output = Vec::new();
        for record in records {
            origins.record(record, received_at, &mut output);
        }
        Ok(output)
    }

    fn original_record(&self, bytes: &[u8]) -> Option<Value> {
        if self.origins.is_some() {
            return None;
        }
        self.inner.decode(bytes).ok()?.pop()
    }

    fn take_rejections(&mut self, now: DateTime<Utc>, force: bool) -> Option<(&'static str, u64)> {
        let origins = self.origins.as_mut()?;
        origins.expire(now, force);
        let unresolved = origins.take_unresolved();
        (unresolved > 0).then_some(("sapient_bearing_origin_unresolved", unresolved))
    }
}

fn attach_position_error(record: &mut Value, one_sigma: bool) {
    let Some(location) = record.pointer("/detection_report/location") else {
        return;
    };
    if ["x_error", "y_error", "z_error"]
        .iter()
        .all(|field| location[*field].is_null())
    {
        return;
    }
    let coordinate_system = location["coordinate_system"]
        .as_str()
        .unwrap_or("unspecified");
    let datum = location["datum"].as_str().unwrap_or("unspecified");
    let vertical_m = location["z_error"]
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0);
    let mut reported = serde_json::json!({
        "coordinate_system": coordinate_system,
        "datum": datum,
        "x": location["x_error"],
        "y": location["y_error"],
        "z": location["z_error"],
        "statistical_confidence": "unspecified",
    });
    let metres = position_error_metres(location);
    if let Some((east_m, north_m)) = metres {
        reported["east_m"] = east_m.into();
        reported["north_m"] = north_m.into();
        if one_sigma
            && coordinate_system != "LOCATION_COORDINATE_SYSTEM_UTM_M"
            && east_m > 0.0
            && north_m > 0.0
        {
            let major_north = north_m >= east_m;
            record["sapient_position_sigma"] = serde_json::json!({
                "semi_major_m": north_m.max(east_m),
                "semi_minor_m": north_m.min(east_m),
                "orientation_deg": if major_north { 0.0 } else { 90.0 },
                "circular_error_m": 0.59 * (north_m + east_m),
            });
        }
    } else {
        reported["conversion"] = "unavailable".into();
    }
    if let Some(z) = vertical_m {
        reported["vertical_m"] = z.into();
    }
    record["sapient_reported_position_error"] = reported;
}

fn position_error_metres(location: &Value) -> Option<(f64, f64)> {
    let (x, y) = (location["x_error"].as_f64()?, location["y_error"].as_f64()?);
    if !(x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0) {
        return None;
    }
    let system = location["coordinate_system"].as_str()?;
    if system == "LOCATION_COORDINATE_SYSTEM_UTM_M" {
        return Some((x, y));
    }
    if !matches!(
        location["datum"].as_str(),
        Some("LOCATION_DATUM_WGS84_E" | "LOCATION_DATUM_WGS84_G")
    ) {
        return None;
    }
    let mut latitude = location["y"].as_f64()?;
    let (x_rad, y_rad) = match system {
        "LOCATION_COORDINATE_SYSTEM_LAT_LNG_DEG_M" if x <= 180.0 && y <= 90.0 => {
            latitude = latitude.to_radians();
            (x.to_radians(), y.to_radians())
        }
        "LOCATION_COORDINATE_SYSTEM_LAT_LNG_RAD_M"
            if x <= std::f64::consts::PI && y <= std::f64::consts::FRAC_PI_2 =>
        {
            (x, y)
        }
        _ => return None,
    };
    if !latitude.is_finite() || latitude.abs() > std::f64::consts::FRAC_PI_2 {
        return None;
    }
    // WGS84 local east/north lengths for the declared angular coordinate units.
    let e2 = 6.694_379_990_14e-3;
    let w = 1.0 - e2 * latitude.sin().powi(2);
    let east_m = x_rad * 6_378_137.0 * latitude.cos().abs() / w.sqrt();
    let north_m = y_rad * 6_378_137.0 * (1.0 - e2) / w.powf(1.5);
    (east_m.is_finite() && north_m.is_finite()).then_some((east_m, north_m))
}

fn attach_bearing_error(
    record: &mut Value,
    one_sigma: bool,
    angle_units: origin::BearingErrorAngleUnits,
    range_units: origin::BearingErrorRangeUnits,
) {
    let Some(bearing) = record.pointer("/detection_report/range_bearing") else {
        return;
    };
    let system = bearing["coordinate_system"]
        .as_str()
        .unwrap_or("unspecified");
    let (angle_scale, range_scale) = match system {
        "RANGE_BEARING_COORDINATE_SYSTEM_DEGREES_M" => (1.0, 1.0),
        "RANGE_BEARING_COORDINATE_SYSTEM_RADIANS_M" => (180.0 / std::f64::consts::PI, 1.0),
        "RANGE_BEARING_COORDINATE_SYSTEM_DEGREES_KM" => (1.0, 1000.0),
        "RANGE_BEARING_COORDINATE_SYSTEM_RADIANS_KM" => (180.0 / std::f64::consts::PI, 1000.0),
        _ => return,
    };
    let scale = |field: &str, factor: f64| {
        bearing[field]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| v * factor)
    };
    let azimuth_deg = scale("azimuth", angle_scale);
    let elevation_deg = scale("elevation", angle_scale);
    let range_m = scale("range", range_scale);
    let error_angle_scale = match angle_units {
        origin::BearingErrorAngleUnits::Radians => 180.0 / std::f64::consts::PI,
        origin::BearingErrorAngleUnits::CoordinateSystem => angle_scale,
    };
    let error_range_scale = match range_units {
        origin::BearingErrorRangeUnits::Metres => 1.0,
        origin::BearingErrorRangeUnits::CoordinateSystem => range_scale,
    };
    let azimuth_error_deg = scale("azimuth_error", error_angle_scale).filter(|v| *v >= 0.0);
    let elevation_error_deg = scale("elevation_error", error_angle_scale).filter(|v| *v >= 0.0);
    let range_error_m = scale("range_error", error_range_scale).filter(|v| *v >= 0.0);
    let has_reported_error = ["azimuth_error", "elevation_error", "range_error"]
        .iter()
        .any(|field| !bearing[*field].is_null());
    let reported = serde_json::json!({
        "coordinate_system": system,
        "datum": bearing["datum"],
        "azimuth_error": bearing["azimuth_error"],
        "elevation_error": bearing["elevation_error"],
        "range_error": bearing["range_error"],
        "azimuth_deg": azimuth_error_deg,
        "elevation_deg": elevation_error_deg,
        "range_m": range_error_m,
        "angle_units": match angle_units {
            origin::BearingErrorAngleUnits::Radians => "radians",
            origin::BearingErrorAngleUnits::CoordinateSystem => "coordinate_system",
        },
        "range_units": match range_units {
            origin::BearingErrorRangeUnits::Metres => "metres",
            origin::BearingErrorRangeUnits::CoordinateSystem => "coordinate_system",
        },
        "statistical_confidence": "unspecified",
    });
    record["sapient_normalized_bearing"] = serde_json::json!({
        "azimuth_deg": azimuth_deg,
        "elevation_deg": elevation_deg,
        "range_m": range_m,
    });
    if has_reported_error {
        record["sapient_reported_bearing_error"] = reported;
        if one_sigma {
            record["sapient_bearing_sigma"] = serde_json::json!({
                "azimuth_deg": azimuth_error_deg.filter(|v| *v > 0.0),
                "range_m": range_error_m.filter(|v| *v > 0.0),
            });
        }
    }
}

fn attach_velocity_error(record: &mut Value) {
    let Some(velocity) = record.pointer("/detection_report/enu_velocity") else {
        return;
    };
    if ["east_rate_error", "north_rate_error", "up_rate_error"]
        .iter()
        .all(|field| velocity[*field].is_null())
    {
        return;
    }
    let reported = serde_json::json!({
        "east_mps": velocity["east_rate_error"],
        "north_mps": velocity["north_rate_error"],
        "up_mps": velocity["up_rate_error"],
        "statistical_confidence": "unspecified",
    });
    record["sapient_reported_velocity_error"] = reported;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::{MapOutcome, MappingSpec};
    use prost::Message;
    use sapient_rs::bsi_flex_335_v2_0::{
        DetectionReport, EnuVelocity, Location, LocationCoordinateSystem, LocationDatum,
        RangeBearing, RangeBearingCoordinateSystem, RangeBearingDatum, SapientMessage,
        detection_report, sapient_message,
    };
    use serde_json::json;

    fn point_error(system: &str, latitude: f64, x_error: f64, y_error: f64) -> Value {
        json!({"detection_report": {"location": {
            "coordinate_system": system,
            "datum": "LOCATION_DATUM_WGS84_E",
            "y": latitude,
            "x_error": x_error,
            "y_error": y_error
        }}})
    }

    #[test]
    fn converts_sapient_angular_errors_to_wgs84_metres() {
        let mut degrees = point_error(
            "LOCATION_COORDINATE_SYSTEM_LAT_LNG_DEG_M",
            60.0,
            0.001,
            0.001,
        );
        attach_position_error(&mut degrees, false);
        let e = &degrees["sapient_reported_position_error"];
        assert!(degrees.get("sapient_position_sigma").is_none());
        assert_eq!(e["statistical_confidence"], "unspecified");
        assert!((e["north_m"].as_f64().unwrap() - 111.412).abs() < 0.1);
        assert!((e["east_m"].as_f64().unwrap() - 55.8).abs() < 0.1);

        let mut radians = point_error(
            "LOCATION_COORDINATE_SYSTEM_LAT_LNG_RAD_M",
            60.0_f64.to_radians(),
            0.001_f64.to_radians(),
            0.001_f64.to_radians(),
        );
        attach_position_error(&mut radians, true);
        assert!(
            (radians["sapient_reported_position_error"]["north_m"]
                .as_f64()
                .unwrap()
                - e["north_m"].as_f64().unwrap())
            .abs()
                < 1e-6
        );
        assert_eq!(radians["sapient_position_sigma"]["orientation_deg"], 0.0);
    }

    #[test]
    fn leaves_missing_or_invalid_errors_unmapped() {
        for (x, y) in [(0.0, 0.001), (0.001, 0.0), (5000.0, 5000.0)] {
            let mut report = point_error("LOCATION_COORDINATE_SYSTEM_LAT_LNG_DEG_M", 51.0, x, y);
            attach_position_error(&mut report, true);
            assert!(report.get("sapient_position_sigma").is_none());
        }
        let mut report = point_error("LOCATION_COORDINATE_SYSTEM_UNSPECIFIED", 51.0, 0.001, 0.001);
        attach_position_error(&mut report, true);
        assert!(report.get("sapient_position_sigma").is_none());
    }

    #[test]
    fn utm_errors_keep_grid_units_without_inventing_a_true_north_sigma() {
        let mut report = point_error("LOCATION_COORDINATE_SYSTEM_UTM_M", 5_700_000.0, 12.0, 18.0);
        attach_position_error(&mut report, true);
        assert_eq!(report["sapient_reported_position_error"]["east_m"], 12.0);
        assert_eq!(report["sapient_reported_position_error"]["north_m"], 18.0);
        assert!(report.get("sapient_position_sigma").is_none());
    }

    #[test]
    fn decodes_protobuf_location_error_without_assuming_sigma() {
        let message = SapientMessage {
            node_id: Some("9f283943-5d13-4dce-9ef4-d5d4c187b839".into()),
            content: Some(sapient_message::Content::DetectionReport(DetectionReport {
                report_id: Some("01K123456789ABCDEFGHJKMNPQR".into()),
                location_oneof: Some(detection_report::LocationOneof::Location(Location {
                    x: Some(5.0),
                    y: Some(60.0),
                    x_error: Some(0.001),
                    y_error: Some(0.001),
                    coordinate_system: Some(LocationCoordinateSystem::LatLngDegM.into()),
                    datum: Some(LocationDatum::Wgs84E.into()),
                    ..Default::default()
                })),
                ..Default::default()
            })),
            ..Default::default()
        };
        let bytes = message.encode_to_vec();
        let mut decoder = Sapient::new().decoder(&Value::Null).unwrap();
        let records = decoder.decode(&bytes, Utc::now()).unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert!(
            record["sapient_reported_position_error"]["east_m"]
                .as_f64()
                .unwrap()
                > 55.0
        );
        assert!(record.get("sapient_position_sigma").is_none());

        let mut decoder = Sapient::new()
            .decoder(&json!({"position_error_is_one_sigma": true}))
            .unwrap();
        let modeled = decoder.decode(&bytes, Utc::now()).unwrap();
        assert!(
            modeled[0]["sapient_position_sigma"]["semi_major_m"]
                .as_f64()
                .unwrap()
                > 110.0
        );

        let mapping: MappingSpec = serde_json::from_value(json!({"rules": [{
            "name": "point",
            "key": "detection_report.report_id",
            "fields": {
                "position.latitude": "detection_report.location.y",
                "position.longitude": "detection_report.location.x",
                "uncertainty.ellipse.semi_major_m": "sapient_position_sigma.semi_major_m",
                "uncertainty.ellipse.semi_minor_m": "sapient_position_sigma.semi_minor_m",
                "uncertainty.ellipse.orientation_deg": "sapient_position_sigma.orientation_deg"
            }
        }]}))
        .unwrap();
        mapping.validate().unwrap();
        let MapOutcome::Mapped(unmodeled) = mapping.apply(record) else {
            panic!("point did not map")
        };
        assert!(unmodeled[0].fields.get("uncertainty").is_none());
        let MapOutcome::Mapped(modeled) = mapping.apply(&modeled[0]) else {
            panic!("point did not map")
        };
        assert!(
            modeled[0].fields["uncertainty"]["ellipse"]["semi_major_m"]
                .as_f64()
                .unwrap()
                > 110.0
        );
    }

    #[test]
    fn decodes_protobuf_bearing_units_without_assuming_sigma() {
        for (system, angle, range) in [
            (RangeBearingCoordinateSystem::DegreesM, 90.0, 1200.0),
            (
                RangeBearingCoordinateSystem::RadiansM,
                std::f64::consts::FRAC_PI_2,
                1200.0,
            ),
            (RangeBearingCoordinateSystem::DegreesKm, 90.0, 1.2),
            (
                RangeBearingCoordinateSystem::RadiansKm,
                std::f64::consts::FRAC_PI_2,
                1.2,
            ),
        ] {
            let message = SapientMessage {
                content: Some(sapient_message::Content::DetectionReport(DetectionReport {
                    location_oneof: Some(detection_report::LocationOneof::RangeBearing(
                        RangeBearing {
                            azimuth: Some(angle),
                            azimuth_error: Some(0.01),
                            range: Some(range),
                            range_error: Some(100.0),
                            coordinate_system: Some(system.into()),
                            datum: Some(RangeBearingDatum::True.into()),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                })),
                ..Default::default()
            };
            let mut decoder = Sapient::new().decoder(&Value::Null).unwrap();
            let record = decoder
                .decode(&message.encode_to_vec(), Utc::now())
                .unwrap()
                .remove(0);
            let normalized = &record["sapient_normalized_bearing"];
            assert!((normalized["azimuth_deg"].as_f64().unwrap() - 90.0).abs() < 1e-9);
            assert!((normalized["range_m"].as_f64().unwrap() - 1200.0).abs() < 1e-9);
            assert!(record.get("sapient_bearing_sigma").is_none());
            assert_eq!(
                record["sapient_reported_bearing_error"]["statistical_confidence"],
                "unspecified"
            );
            assert!(
                (record["sapient_reported_bearing_error"]["azimuth_deg"]
                    .as_f64()
                    .unwrap()
                    - 0.01_f64.to_degrees())
                .abs()
                    < 1e-9
            );
            assert_eq!(record["sapient_reported_bearing_error"]["range_m"], 100.0);
        }
    }

    #[test]
    fn keeps_enu_velocity_error_separate_from_covariance() {
        let message = SapientMessage {
            content: Some(sapient_message::Content::DetectionReport(DetectionReport {
                velocity_oneof: Some(detection_report::VelocityOneof::EnuVelocity(EnuVelocity {
                    east_rate: Some(10.0),
                    north_rate: Some(20.0),
                    east_rate_error: Some(2.0),
                    north_rate_error: Some(3.0),
                    ..Default::default()
                })),
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut decoder = Sapient::new().decoder(&Value::Null).unwrap();
        let record = decoder
            .decode(&message.encode_to_vec(), Utc::now())
            .unwrap()
            .remove(0);
        assert_eq!(record["sapient_reported_velocity_error"]["east_mps"], 2.0);
        assert_eq!(record["sapient_reported_velocity_error"]["north_mps"], 3.0);
        assert!(record.get("sapient_velocity_sigma").is_none());
    }

    #[test]
    fn manifest_is_valid() {
        let s = Sapient::new();
        s.manifest().validate().unwrap();
        assert_eq!(s.manifest().name, "sapient");
        assert!(s.manifest().provides(Kind::Codec));
        assert!(!s.manifest().provides(Kind::Tracker));
    }

    #[test]
    fn only_a_stateless_decoder_confirms_original_frame_evidence() {
        let plugin = Sapient::new();
        let bytes = [0x12, 0x01, b'x'];
        let direct = plugin.decoder(&Value::Null).unwrap();
        assert_eq!(direct.original_record(&bytes).unwrap()["node_id"], "x");
        let stateful = plugin
            .decoder(&serde_json::json!({"resolve_bearing_origin": true}))
            .unwrap();
        assert!(stateful.original_record(&bytes).is_none());
    }

    #[test]
    fn decoder_accepts_defaults_and_rejects_unknown_options() {
        let s = Sapient::new();
        assert!(s.decoder(&Value::Null).is_ok());
        let e = s
            .decoder(&serde_json::json!({"unknown": true}))
            .err()
            .unwrap();
        assert!(e.contains("unknown field"), "{e}");
        assert!(s.decoder(&serde_json::json!({})).is_ok());
    }
}
