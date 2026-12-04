//! GPS-10's waypoints to and from GPX 1.1 (Ferrite Console decision 396): the waypoints (`wpt`) of a GPX file in,
//! each with its name (cut to the radio's 16 characters; "WP n" when it has none), and the radio's out. Routes' and
//! tracks' points aren't waypoints and stay out. Mirrors Console's `gpx.ts`; no XML crate needed.

pub const NAME_MAX: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub struct GpxPoint {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Whether `text` looks like a GPX file rather than CSV.
pub fn looks_like_gpx(text: &str) -> bool {
    let head: String = text.chars().take(2048).collect::<String>().to_ascii_lowercase();
    head.contains("<gpx") || head.contains("<wpt")
}

fn unescape(s: &str) -> String {
    // CDATA sections are taken literally.
    let mut s = s.to_string();
    while let Some(a) = s.find("<![CDATA[") {
        let Some(b) = s[a..].find("]]>") else { break };
        let inner = s[a + 9..a + b].to_string();
        s.replace_range(a..a + b + 3, &inner);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "amp" => Some('&'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The numeric value of attribute `name` in a tag's attribute text, quoted with `"` or `'`.
fn attr(tag: &str, name: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(i) = tag[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let word_start = at == 0 || !tag.as_bytes()[at - 1].is_ascii_alphanumeric();
        let rest = tag[from..].trim_start();
        if !word_start || !rest.starts_with('=') {
            continue;
        }
        let rest = rest[1..].trim_start();
        let q = rest.chars().next()?;
        if q != '"' && q != '\'' {
            return None;
        }
        let end = rest[1..].find(q)?;
        return rest[1..1 + end].trim().parse().ok();
    }
    None
}

/// The waypoints in a GPX file, in its order; positions outside ±90/±180 or unreadable are left out.
pub fn parse(text: &str) -> Vec<GpxPoint> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("<wpt") {
        let after = &rest[i + 4..];
        // `<wpt` must be the whole tag name
        if after.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        let self_closing = after[..gt].ends_with('/');
        let attrs = &after[..if self_closing { gt - 1 } else { gt }];
        let (body, next) = if self_closing {
            ("", &after[gt + 1..])
        } else {
            match after[gt + 1..].find("</wpt>") {
                Some(e) => (&after[gt + 1..gt + 1 + e], &after[gt + 1 + e + 6..]),
                None => ("", &after[gt + 1..]),
            }
        };
        rest = next;
        let (Some(lat), Some(lon)) = (attr(attrs, "lat"), attr(attrs, "lon")) else { continue };
        if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
            continue;
        }
        let name = body
            .find("<name>")
            .and_then(|a| body[a + 6..].find("</name>").map(|b| &body[a + 6..a + 6 + b]))
            .map(|n| unescape(n).split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("WP {}", out.len() + 1));
        out.push(GpxPoint { name: name.chars().take(NAME_MAX).collect(), lat, lon });
    }
    out
}

/// The waypoints as a GPX 1.1 file.
pub fn to_gpx(points: &[GpxPoint], creator: &str) -> String {
    let wpts: Vec<String> = points
        .iter()
        .map(|p| format!("  <wpt lat=\"{:.7}\" lon=\"{:.7}\"><name>{}</name></wpt>", p.lat, p.lon, escape(&p.name)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"{}\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n{}\n</gpx>\n",
        escape(creator),
        wpts.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_waypoints_only() {
        let text = r#"<?xml version="1.0"?>
<gpx version="1.1">
  <wpt lat="45.5" lon='-75.25'><ele>80</ele><name> Summit &amp; Hut </name></wpt>
  <wpt lon="10" lat="20"/>
  <wpt lat="95" lon="0"><name>Bad</name></wpt>
  <wpt lat="1" lon="2"><name><![CDATA[A<B> very long waypoint name]]></name></wpt>
  <rte><rtept lat="1" lon="1"><name>route</name></rtept></rte>
  <trk><trkseg><trkpt lat="2" lon="2"/></trkseg></trk>
</gpx>"#;
        let pts = parse(text);
        assert_eq!(pts.len(), 3, "{pts:?}");
        assert_eq!(pts[0], GpxPoint { name: "Summit & Hut".into(), lat: 45.5, lon: -75.25 });
        assert_eq!(pts[1].name, "WP 2");
        assert_eq!((pts[1].lat, pts[1].lon), (20.0, 10.0));
        assert_eq!(pts[2].name, "A<B> very long w");
        assert!(looks_like_gpx(text));
        assert!(!looks_like_gpx("name,latitude,longitude\n"));
    }

    #[test]
    fn roundtrips() {
        let pts = vec![
            GpxPoint { name: "Tom & \"Jerry\"".into(), lat: 49.25, lon: -123.1 },
            GpxPoint { name: "Café".into(), lat: -33.8688, lon: 151.2093 },
        ];
        let text = to_gpx(&pts, "RustPlug");
        assert!(text.contains("creator=\"RustPlug\""));
        assert_eq!(parse(&text), pts);
    }
}
