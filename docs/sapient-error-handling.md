# SAPIENT Error Handling

OpenTrack's SAPIENT codec decodes BSI Flex 335 v2.0 messages before the source mapping runs. This page describes the codec's reported-error fields and its optional statistical models.

## Format Basis

[BSI Flex 335 v2.0:2024-03](https://www.bsigroup.com/siteassets/pdf/en/insights-and-media/insights/brochures/bsi-flex-335.pdf) defines location errors in clause 5.2.2, Tables 3 and 4; range and bearing errors in clause 5.2.2.5, Tables 7 and 9; and ENU velocity errors in clause 5.3, Table 11. The fields are optional. The standard does not say that a reported error is one standard deviation, circular error probable, or a covariance.

## Decoder Output

For a point report, `sapient_reported_position_error` retains the source values, coordinate system, datum, and statistical-confidence status. Valid angular errors are converted to local east and north distances on WGS84. UTM horizontal errors are already in metres. Missing or invalid values remain in the original report; `conversion: unavailable` indicates that no metre conversion was made.

For a bearing report, `sapient_normalized_bearing` contains the measured azimuth and elevation in degrees and range in metres. `sapient_reported_bearing_error` retains the original error values and the error-unit interpretation. Table 7 describes angular errors in radians and range error in metres, while Table 9 also defines degree and kilometre coordinate systems. The codec uses Table 7 units for errors by default. Source options can select `coordinate_system` units for a sensor that uses those instead. ENU velocity errors remain in metres per second in `sapient_reported_velocity_error`.

None of these reported-error fields becomes a statistical ellipse by default. The original protobuf is unchanged. The source capture trace exposes the decoded fields.

## Statistical Model

`position_error_is_one_sigma` and `bearing_error_is_one_sigma` default to `false`. Enable one only if the sensor's error convention is independently known to be one standard deviation. The codec then emits `sapient_position_sigma` or `sapient_bearing_sigma` for a source mapping to use. The point model accepts WGS84 degree and radian coordinates; UTM grid-axis errors remain reported errors because a true-north ellipse needs the grid convergence. The bearing model uses the configured error-unit interpretation.

An absent or unusable sigma field leaves the source mapping's normal tracker fallback in place. This fallback is a tracker setting, not a value supplied by SAPIENT. Review the source model and fallback before using them to tune correlation.
