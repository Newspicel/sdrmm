//! The structured value of a decoded argument, in the shared CPDLC shape: altitudes as
//! `{fl}` or `{ft}`, speeds as `{kt}` or `{mach}`, positions as `{fix}` or `{lat, lon}`,
//! route clearances in the route plans shape.

use serde_json::{Map, Value, json};

use super::schema::{Ty, alt_type, format_of, resolve};
use super::text::{choice_parts, int, split_words, text_of};

pub(super) fn snake(s: &str) -> String {
    split_words(s, '_', char::to_ascii_lowercase)
}

/// Clearer names for some run-together ASN.1 member names.
fn rename(key: &str) -> Option<&'static str> {
    Some(match key {
        "positioncurrent" => "position",
        "timeatpositioncurrent" => "time",
        "fixnext" => "next_fix",
        "timeetaatfixnext" => "next_fix_eta",
        "fixnextplusone" => "next_next_fix",
        "timeetadestination" => "destination_eta",
        "speedground" => "ground_speed",
        "routeinformation-seqOf" => "route",
        "latitudeLongitude-seqOf" => "points",
        "aTWalongtrackwaypointsequence" => "along_track_waypoints",
        "rTArequiredtimearrivalsequenc" => "required_arrival_times",
        _ => return None,
    })
}

fn scaled(name: &str, n: i64) -> Option<Value> {
    let f = format_of(name)?;
    let x = n as f64 * f.scale;
    let r = 10f64.powi(f.decimals as i32);
    let x = (x * r).round() / r;
    Some(if x.fract() == 0.0 && x.abs() < 1e15 {
        json!(x as i64)
    } else {
        json!(x)
    })
}

fn round5(x: f64) -> f64 {
    (x * 1e5).round() / 1e5
}

fn lat_lon(v: &Value) -> Value {
    let part = |p: &Value, deg: &str, dir: &str| {
        let d = int(p, deg) as f64
            + p.get("minutesLatLon").and_then(Value::as_i64).unwrap_or(0) as f64 / 600.0;
        let neg = matches!(p[dir].as_str(), Some("south" | "west"));
        round5(if neg { -d } else { d })
    };
    json!({
        "lat": part(&v["latitude"], "latitudeDegrees", "latitudeDirection"),
        "lon": part(&v["longitude"], "longitudeDegrees", "longitudeDirection"),
    })
}

fn merge(into: &mut Map<String, Value>, v: Value) {
    if let Value::Object(m) = v {
        into.extend(m);
    }
}

fn trimmed(v: &Value) -> Value {
    json!(v.as_str().unwrap_or("").trim())
}

/// A fix, with its coordinates when sent.
fn fix(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("fix".into(), trimmed(&v["fixName"]));
    if let Some(ll) = v.get("latitudeLongitude") {
        merge(&mut out, lat_lon(ll));
    }
    out
}

/// A fix (with its coordinates when sent) and a bearing.
fn place_bearing(v: &Value) -> Option<Map<String, Value>> {
    let mut out = fix(v);
    merge(&mut out, value_of("FANSDegrees", &v["degrees"])?);
    Some(out)
}

fn place_bearing_distance(v: &Value) -> Option<Value> {
    let mut out = place_bearing(v)?;
    merge(&mut out, value_of("FANSDistance", &v["distance"])?);
    Some(Value::Object(out))
}

/// `31L` style: the direction and L/R/C.
fn runway(v: &Value) -> Value {
    let config = match v["runwayConfiguration"].as_str() {
        Some("left") => "L",
        Some("right") => "R",
        Some("center") => "C",
        _ => "",
    };
    json!(format!("{:02}{}", int(v, "runwayDirection"), config))
}

fn procedure(v: &Value) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), trimmed(&v["procedure"]));
    if let Some(t) = v.get("procedureTransition") {
        out.insert("transition".into(), trimmed(t));
    }
    Value::Object(out)
}

/// One element of a route: `{fix}` (plus lat/lon when sent), `{lat, lon}`,
/// `{fix, deg, nm}`, `{place_bearings: [{fix, deg}, {fix, deg}]}`, `{airway}` or
/// `{track, points: [{lat, lon}]}`.
fn route_item(v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    Some(match alt {
        "publishedIdentifier" => Value::Object(fix(x)),
        "latitudeLongitude" => lat_lon(x),
        "placeBearingPlaceBearing" => json!({
            "place_bearings": x
                .as_array()?
                .iter()
                .map(|pb| place_bearing(pb).map(Value::Object))
                .collect::<Option<Vec<_>>>()?,
        }),
        "placeBearingDistance" => place_bearing_distance(x)?,
        "airwayIdentifier" => json!({"airway": trimmed(x)}),
        "trackDetail" => json!({
            "track": trimmed(&x["trackName"]),
            "points": x["latitudeLongitude-seqOf"]
                .as_array()?
                .iter()
                .map(lat_lon)
                .collect::<Vec<_>>(),
        }),
        _ => {
            let (_, ty) = resolve("FANSRouteInformation")?;
            json!({ snake(alt): value_of(alt_type(ty, alt)?, x)? })
        }
    })
}

/// The route plans shape of a `[routeclearance]`: airports, runways, procedures, airway
/// intercept, the route items and the clearance as text. Absent parts are left out.
fn route_clearance(v: &Value) -> Option<Value> {
    let mut out = Map::new();
    for (key, as_) in [
        ("airportDeparture", "departure_airport"),
        ("airportDestination", "destination_airport"),
        ("airwayIntercept", "airway_intercept"),
    ] {
        if let Some(x) = v.get(key) {
            out.insert(as_.into(), trimmed(x));
        }
    }
    for (key, as_) in [
        ("runwayDeparture", "departure_runway"),
        ("runwayArrival", "arrival_runway"),
    ] {
        if let Some(x) = v.get(key) {
            out.insert(as_.into(), runway(x));
        }
    }
    for (key, as_) in [
        ("procedureDeparture", "departure_procedure"),
        ("procedureApproach", "approach_procedure"),
        ("procedureArrival", "arrival_procedure"),
    ] {
        if let Some(x) = v.get(key) {
            out.insert(as_.into(), procedure(x));
        }
    }
    if let Some(items) = v.get("routeinformation-seqOf").and_then(Value::as_array) {
        let route = items.iter().map(route_item).collect::<Option<_>>()?;
        out.insert("route".into(), Value::Array(route));
    }
    if let Some(x) = v.get("routeInformationAdditional") {
        out.insert(
            "additional".into(),
            value_of("FANSRouteInformationAdditional", x)?,
        );
    }
    out.insert("text".into(), json!(text_of("FANSRouteClearance", v)?));
    Some(Value::Object(out))
}

/// A speed by its `FANSSpeed` alternative name and raw value.
fn speed_value(alt: &str, n: i64) -> Value {
    match alt {
        "speedIndicated" => json!({"kt": n * 10}),
        "speedIndicatedMetric" => json!({"kmh": n * 10}),
        "speedTrue" => json!({"kt": n * 10, "true_airspeed": true}),
        "speedTrueMetric" => json!({"kmh": n * 10, "true_airspeed": true}),
        "speedGround" => json!({"kt": n * 10, "ground": true}),
        "speedGroundMetric" => json!({"kmh": n * 10, "ground": true}),
        _ => json!({"mach": n as f64 / 100.0}),
    }
}

fn altitude_value(v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    let n = x.as_i64().unwrap_or(0);
    Some(match alt {
        "altitudeQNH" => json!({"ft": n * 10}),
        "altitudeQNHMeters" => json!({"m": n}),
        "altitudeQFE" => json!({"ft": n * 10, "qfe": true}),
        "altitudeQFEMeters" => json!({"m": n, "qfe": true}),
        "altitudeGNSSFeet" => json!({"ft": n, "gnss": true}),
        "altitudeGNSSMeters" => json!({"m": n, "gnss": true}),
        "altitudeFlightLevel" => json!({"fl": n}),
        _ => json!({"m": n * 10, "metric_fl": true}),
    })
}

fn mhz(v: &Value) -> Value {
    json!({"mhz": v.as_i64().unwrap_or(0) as f64 / 1000.0})
}

fn frequency_value(v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    Some(match alt {
        "frequencyhf" => json!({"khz": x}),
        "frequencysatchannel" => json!({"satchannel": x}),
        _ => mhz(x),
    })
}

fn unit_name_value(v: &Value) -> Option<Value> {
    let (_, facility) = choice_parts(&v["iCAOFacilityIdentification"])?;
    Some(json!({
        "facility": facility.as_str().unwrap_or("").trim(),
        "function": v["iCAOFacilityFunction"],
    }))
}

fn position_value(ty: &'static Ty, v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    match alt {
        "fixName" => Some(json!({"fix": x.as_str().unwrap_or("").trim()})),
        "navaid" | "airport" => Some(json!({alt: x.as_str().unwrap_or("").trim()})),
        "placeBearingDistance" => place_bearing_distance(x),
        _ => value_of(alt_type(ty, alt)?, x),
    }
}

fn degrees_value(v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    Some(if alt == "degreesTrue" {
        json!({"deg": x, "true": true})
    } else {
        json!({"deg": x})
    })
}

fn distance_value(ty: &'static Ty, v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    let n = scaled(alt_type(ty, alt)?, x.as_i64().unwrap_or(0))?;
    let lower = alt.to_ascii_lowercase();
    Some(if lower.contains("km") || lower.contains("metric") {
        json!({"km": n})
    } else {
        json!({"nm": n})
    })
}

fn wind_speed_value(v: &Value) -> Option<Value> {
    let (alt, x) = choice_parts(v)?;
    Some(if alt == "windSpeedMetric" {
        json!({"kmh": x})
    } else {
        json!({"kt": x})
    })
}

/// Structured value of an argument of type `name`.
pub(super) fn value_of(name: &str, v: &Value) -> Option<Value> {
    let (rname, ty) = resolve(name)?;
    match rname {
        "FANSRouteClearance" => route_clearance(v),
        "FANSAltitude" => altitude_value(v),
        "FANSSpeed" => {
            let (alt, x) = choice_parts(v)?;
            Some(speed_value(alt, x.as_i64().unwrap_or(0)))
        }
        "FANSSpeedIndicated"
        | "FANSSpeedIndicatedMetric"
        | "FANSSpeedTrue"
        | "FANSSpeedTrueMetric"
        | "FANSSpeedGround"
        | "FANSSpeedGroundMetric"
        | "FANSSpeedMach"
        | "FANSSpeedMachLarge" => Some(speed_value(
            &format!("s{}", rname.get(5..)?),
            v.as_i64().unwrap_or(0),
        )),
        "FANSFrequencyhf" => Some(json!({"khz": v})),
        "FANSFrequencyvhf" | "FANSFrequencyuhf" => Some(mhz(v)),
        "FANSLatitudeLongitude" => Some(lat_lon(v)),
        "FANSTime" | "FANSRemainingFuel" => Some(json!({"hh": v["hours"], "mm": v["minutes"]})),
        "FANSBeaconCode" => Some(json!(text_of(name, v)?)),
        "FANSFrequency" => frequency_value(v),
        "FANSICAOUnitName" => unit_name_value(v),
        "FANSPosition" => position_value(ty, v),
        "FANSDegrees" => degrees_value(v),
        "FANSDistance" | "FANSLegDistance" => distance_value(ty, v),
        "FANSWindSpeed" => wind_speed_value(v),
        _ => generic_value(name, ty, v),
    }
}

fn generic_value(name: &str, ty: &'static Ty, v: &Value) -> Option<Value> {
    match ty {
        Ty::Int { .. } => scaled(name, v.as_i64().unwrap_or(0)),
        Ty::Str { .. } => Some(json!(v.as_str().unwrap_or("").trim())),
        Ty::Choice { .. } => {
            let (alt, x) = choice_parts(v)?;
            let inner = value_of(alt_type(ty, alt)?, x)?;
            Some(if inner.is_object() {
                inner
            } else {
                json!({ snake(alt): inner })
            })
        }
        Ty::SeqOf { of, .. } => v
            .as_array()?
            .iter()
            .map(|x| value_of(of, x))
            .collect::<Option<_>>()
            .map(Value::Array),
        Ty::Seq(members) => {
            let mut out = Map::new();
            for m in *members {
                if let Some(x) = v.get(m.name) {
                    let k = rename(m.name).map_or_else(|| snake(m.name), str::to_owned);
                    out.insert(k, value_of(m.ty, x)?);
                }
            }
            Some(Value::Object(out))
        }
        _ => Some(v.clone()),
    }
}
