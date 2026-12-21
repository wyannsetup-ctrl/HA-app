#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chrono::{Datelike, Local, SecondsFormat, TimeZone, Timelike};
use eframe::egui::{self, Align, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeMap,HashMap}, fs, net::TcpStream, path::PathBuf, sync::Arc};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};

const KEYRING_SERVICE: &str = "maison-ha";
const KEYRING_USER: &str = "home-assistant-token";
const BG: Color32 = Color32::from_rgb(16, 22, 25);
const PANEL: Color32 = Color32::from_rgb(24, 32, 36);
const PANEL_ALT: Color32 = Color32::from_rgb(34, 44, 48);
const BORDER: Color32 = Color32::from_rgb(43, 55, 59);
const GRID_LINE: Color32 = Color32::from_rgb(41, 52, 56);
const TEXT: Color32 = Color32::from_rgb(235, 241, 238);
const MUTED: Color32 = Color32::from_rgb(145, 160, 162);
const ORANGE: Color32 = Color32::from_rgb(241, 171, 82);
const CYAN: Color32 = Color32::from_rgb(72, 202, 169);
const BLUE: Color32 = Color32::from_rgb(104, 158, 229);
const PURPLE: Color32 = Color32::from_rgb(174, 151, 222);
const PINK: Color32 = Color32::from_rgb(231, 119, 147);

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    #[serde(default)] url: String,
    #[serde(default)] servers: Vec<ServerProfile>,
    #[serde(default)] active_server: String,
    #[serde(default)] favorites: Vec<String>,
    #[serde(default)] scenes: Vec<SavedScene>,
    #[serde(default)] timers: Vec<DeviceTimer>,
    #[serde(default)] action_history: Vec<String>,
    #[serde(default)] energy_alert_kwh: f64,
    #[serde(default)] compact_cards: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
struct ServerProfile { name: String, url: String }

#[derive(Serialize, Deserialize, Clone, Default)]
struct SavedScene { name:String, scene_id:String, entity_ids:Vec<String> }

#[derive(Serialize, Deserialize, Clone, Default)]
struct DeviceTimer { entity_id:String, name:String, due_at:i64 }

#[derive(Default, Clone)]
struct EnergyData {
    preferences: Value,
    info: Value,
    statistics: Value,
    power_statistics: Value,
    live: HashMap<String, Value>,
    devices: Vec<Value>,
    refreshed: String,
    period_start: i64,
    period_end: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab { Overview, Electricity, Now, Devices, Settings }

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnergyRange { Today, Yesterday, Week }

impl EnergyRange {
    fn label(self)->&'static str {match self {Self::Today=>"Aujourd’hui",Self::Yesterday=>"Hier",Self::Week=>"7 jours"}}
}

struct HomeApp {
    url: String,
    token: String,
    message: String,
    connected: bool,
    data: EnergyData,
    tab: Tab,
    devices: Vec<Value>,
    device_filter: String,
    device_message: String,
    expanded_device: Option<String>,
    device_editor_id: String,
    device_number_input: f64,
    device_rgb_input: [u8;3],
    device_hue_input: f64,
    device_saturation_input: f64,
    favorites: Vec<String>,
    area_filter: String,
    favorites_only: bool,
    selected_devices: Vec<String>,
    scenes: Vec<SavedScene>,
    scene_name_input: String,
    timers: Vec<DeviceTimer>,
    timer_minutes: f64,
    action_history: Vec<String>,
    energy_alert_kwh: f64,
    compact_cards: bool,
    device_areas: HashMap<String,String>,
    range: EnergyRange,
    servers: Vec<ServerProfile>,
    server_name: String,
    server_name_input: String,
}

fn settings_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|path| PathBuf::from(path).join("maison-ha").join("config.json"))
}

fn load_settings() -> Settings {
    settings_path().and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn token_account(url: &str) -> String { format!("home-assistant:{}", url.trim().trim_end_matches('/')) }

fn load_token(url: &str) -> Option<String> { keyring::Entry::new(KEYRING_SERVICE,&token_account(url)).and_then(|entry|entry.get_password()).ok() }

fn save_settings(app:&HomeApp) -> Result<(), String> {
    let path = settings_path().ok_or("Dossier de configuration Windows introuvable.")?;
    fs::create_dir_all(path.parent().ok_or("Chemin de configuration invalide.")?).map_err(|e| e.to_string())?;
    let settings=Settings {url:app.url.clone(),servers:app.servers.clone(),active_server:app.url.clone(),favorites:app.favorites.clone(),scenes:app.scenes.clone(),timers:app.timers.clone(),action_history:app.action_history.clone(),energy_alert_kwh:app.energy_alert_kwh,compact_cards:app.compact_cards};
    fs::write(path, serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let entry = keyring::Entry::new(KEYRING_SERVICE, &token_account(&app.url)).map_err(|e| e.to_string())?;
    if app.token.trim().is_empty() { let _ = entry.delete_credential(); } else { entry.set_password(app.token.trim()).map_err(|e| e.to_string())?; }
    Ok(())
}

fn connect_ws(url: &str, token: &str) -> Result<(WebSocket<MaybeTlsStream<TcpStream>>, u64), String> {
    let ws_url = url.trim().trim_end_matches('/')
        .replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let (mut socket, _) = tungstenite::connect(format!("{ws_url}/api/websocket"))
        .map_err(|e| format!("WebSocket : {e}"))?;
    let first = socket.read().map_err(|e| e.to_string())?;
    let first: Value = serde_json::from_str(first.to_text().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if first["type"] != "auth_required" { return Err("Réponse d’authentification Home Assistant inattendue.".into()); }
    socket.send(Message::Text(json!({"type":"auth", "access_token":token}).to_string().into())).map_err(|e| e.to_string())?;
    let auth: Value = serde_json::from_str(socket.read().map_err(|e| e.to_string())?.to_text().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if auth["type"] != "auth_ok" { return Err("Jeton refusé par Home Assistant.".into()); }
    Ok((socket, 1))
}

fn ws_call(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, id: &mut u64, command: Value) -> Result<Value, String> {
    let request_id = *id;
    *id += 1;
    let mut request = command.as_object().cloned().ok_or("Commande WebSocket invalide.")?;
    request.insert("id".into(), json!(request_id));
    socket.send(Message::Text(Value::Object(request).to_string().into())).map_err(|e| e.to_string())?;
    loop {
        let message = socket.read().map_err(|e| e.to_string())?;
        if !message.is_text() { continue; }
        let response: Value = serde_json::from_str(message.to_text().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        if response["id"].as_u64() != Some(request_id) { continue; }
        if response["success"] == false {
            return Err(response["error"]["message"].as_str().unwrap_or("La commande Home Assistant a échoué.").to_string());
        }
        return Ok(response["result"].clone());
    }
}

fn collect_stat_ids(value: &Value, key: Option<&str>, energy: &mut Vec<String>, power: &mut Vec<String>, live: &mut Vec<String>) {
    match value {
        Value::Object(object) => for (k, v) in object { collect_stat_ids(v, Some(k), energy, power, live); },
        Value::Array(values) => for value in values { collect_stat_ids(value, key, energy, power, live); },
        Value::String(id) => match key.unwrap_or("") {
            "stat_energy_from" | "stat_energy_to" | "stat_consumption" | "stat_cost" | "stat_compensation" => energy.push(id.clone()),
            "stat_rate" => { power.push(id.clone()); live.push(id.clone()); },
            "stat_soc" => live.push(id.clone()),
            _ => {},
        },
        _ => {},
    }
}

fn load_energy_data(url: &str, token: &str, range: EnergyRange) -> Result<EnergyData, String> {
    let (mut socket, mut id) = connect_ws(url, token)?;
    let prefs = ws_call(&mut socket, &mut id, json!({"type":"energy/get_prefs"}))?;
    let info = ws_call(&mut socket, &mut id, json!({"type":"energy/info"}))?;
    let mut energy_ids = Vec::new();
    let mut power_ids = Vec::new();
    let mut live_ids = Vec::new();
    collect_stat_ids(&prefs, None, &mut energy_ids, &mut power_ids, &mut live_ids);
    for map_name in ["cost_sensors", "fixed_cost_sensors"] {
        if let Some(map)=info[map_name].as_object() {energy_ids.extend(map.values().filter_map(Value::as_str).map(str::to_owned));}
    }
    if let Some(fixed_costs)=prefs["fixed_costs"].as_array() {
        for fixed_cost in fixed_costs {
            if let Some(id)=info["fixed_cost_sensors"][fixed_cost["id"].as_str().unwrap_or("")].as_str() {energy_ids.push(id.to_owned());}
        }
    }
    energy_ids.sort(); energy_ids.dedup(); power_ids.sort(); power_ids.dedup(); live_ids.sort(); live_ids.dedup();

    let now = Local::now();
    let today=now.date_naive();
    let start_date=match range {EnergyRange::Today=>today,EnergyRange::Yesterday=>today.pred_opt().unwrap_or(today),EnergyRange::Week=>today-chrono::Days::new(6)};
    let start = start_date.and_hms_opt(0, 0, 0).unwrap().and_local_timezone(Local).single().unwrap();
    let end=if range==EnergyRange::Yesterday {today.and_hms_opt(0,0,0).unwrap().and_local_timezone(Local).single().unwrap()} else {now};
    let start_text = start.to_rfc3339_opts(SecondsFormat::Secs, false);
    let end_text = end.to_rfc3339_opts(SecondsFormat::Secs, false);
    let stats = if energy_ids.is_empty() { json!({}) } else {
        ws_call(&mut socket, &mut id, json!({
            "type":"recorder/statistics_during_period", "start_time":start_text.clone(),
            "end_time":end_text.clone(), "statistic_ids":energy_ids,
            "period":if range==EnergyRange::Today {"5minute"} else {"hour"},
            "units":{"energy":"kWh"}, "types":["change"]
        }))?
    };
    let power_stats = if power_ids.is_empty() { json!({}) } else {
        ws_call(&mut socket, &mut id, json!({
            "type":"recorder/statistics_during_period", "start_time":start_text,
            "end_time":end_text, "statistic_ids":power_ids, "period":"5minute",
            "units":{"power":"kW"}, "types":["mean"]
        }))?
    };
    let area_registry=ws_call(&mut socket,&mut id,json!({"type":"config/area_registry/list"})).unwrap_or_else(|_|json!([]));
    let device_registry=ws_call(&mut socket,&mut id,json!({"type":"config/device_registry/list"})).unwrap_or_else(|_|json!([]));
    let entity_registry=ws_call(&mut socket,&mut id,json!({"type":"config/entity_registry/list"})).unwrap_or_else(|_|json!([]));
    let _ = socket.close(None);

    let client = reqwest::blocking::Client::new();
    let mut live = HashMap::new();
    for stat_id in live_ids {
        if stat_id.contains('.') {
            if let Ok(value) = client.get(format!("{}/api/states/{}", url.trim_end_matches('/'), stat_id))
                .bearer_auth(token).send().and_then(reqwest::blocking::Response::error_for_status)
                .and_then(|response| response.json::<Value>()) {
                live.insert(stat_id, value);
            }
        }
    }
    let mut devices:Vec<Value>=client.get(format!("{}/api/states",url.trim_end_matches('/'))).bearer_auth(token)
        .send().and_then(reqwest::blocking::Response::error_for_status)
        .and_then(|response|response.json::<Vec<Value>>()).unwrap_or_default()
        .into_iter().filter(|entity|matches!(entity["entity_id"].as_str().unwrap_or("").split('.').next().unwrap_or(""),
            "light"|"switch"|"cover"|"fan"|"climate"|"lock"|"media_player"|"vacuum")).collect();
    let area_names=area_registry.as_array().into_iter().flatten().filter_map(|area|Some((area["area_id"].as_str()?.to_string(),area["name"].as_str()?.to_string()))).collect::<HashMap<_,_>>();
    let device_area=device_registry.as_array().into_iter().flatten().filter_map(|device|Some((device["id"].as_str()?.to_string(),device["area_id"].as_str()?.to_string()))).collect::<HashMap<_,_>>();
    let entity_area=entity_registry.as_array().into_iter().flatten().filter_map(|entity|{let id=entity["entity_id"].as_str()?.to_string();let area=entity["area_id"].as_str().map(str::to_string).or_else(||entity["device_id"].as_str().and_then(|d|device_area.get(d).cloned()))?;Some((id,area))}).collect::<HashMap<_,_>>();
    for entity in &mut devices {let entity_id=entity["entity_id"].as_str().unwrap_or("");let direct=entity["attributes"]["area"].as_str().or_else(||entity["attributes"]["room"].as_str());let area=direct.map(str::to_string).or_else(||entity_area.get(entity_id).and_then(|id|area_names.get(id).cloned())).unwrap_or_else(||"Sans pièce".into());if let Some(object)=entity.as_object_mut(){object.insert("_maisonflux_area".into(),json!(area));}}
    Ok(EnergyData { preferences: prefs, info, statistics: stats, power_statistics: power_stats, live, devices, refreshed: now.format("%H:%M").to_string(), period_start:start.timestamp(), period_end:end.timestamp() })
}

fn source_values(data: &EnergyData, source_type: &str, field: &str) -> Vec<(String, f64)> {
    data.preferences["energy_sources"].as_array().into_iter().flatten()
        .filter(|source| source["type"] == source_type)
        .filter_map(|source| {
            let id = source[field].as_str()?;
            let sum = data.statistics[id].as_array()?.iter().filter_map(|row| row["change"].as_f64()).sum::<f64>();
            Some((source["name"].as_str().unwrap_or(source_type).to_string(), sum))
        }).collect()
}

fn energy_sum(data: &EnergyData, source_type: &str, field: &str) -> f64 {
    let value=source_values(data, source_type, field).iter().map(|(_, v)| *v).sum::<f64>();
    if value.abs()<0.005 {0.0} else {value}
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn money(data: &EnergyData) -> Option<f64> {
    let grid = data.preferences["energy_sources"].as_array()?.iter().filter(|s| s["type"] == "grid").collect::<Vec<_>>();
    let mut sum = 0.0; let mut found = false;
    for source in grid {
        for (field,energy_field,negative) in [("stat_cost","stat_energy_from",false),("stat_compensation","stat_energy_to",true)] {
            let id=source[field].as_str().or_else(||source[energy_field].as_str().and_then(|energy_id|data.info["cost_sensors"][energy_id].as_str()));
            if let Some(id) = id {
                let value = data.statistics[id].as_array().into_iter().flatten().filter_map(|row| row["change"].as_f64()).sum::<f64>();
                if data.statistics[id].as_array().is_some_and(|rows|!rows.is_empty()) { found = true; }
                if negative { sum -= value; } else { sum += value; }
            }
        }
    }
    if let Some(fixed_costs)=data.preferences["fixed_costs"].as_array() {
        for fixed_cost in fixed_costs {
            let id=fixed_cost["id"].as_str().and_then(|id|data.info["fixed_cost_sensors"][id].as_str());
            if let Some(id)=id {
                let rows=data.statistics[id].as_array();
                if rows.is_some_and(|rows|!rows.is_empty()) {found=true;}
                sum+=rows.into_iter().flatten().filter_map(|row|row["change"].as_f64()).sum::<f64>();
            }
        }
    }
    found.then_some(sum)
}

fn fmt_kwh(v: f64) -> String { format!("{v:.2} kWh") }
fn fmt_eur(v: Option<f64>) -> String { v.map(|value| format!("{value:.2} €")).unwrap_or_else(|| "—".into()) }

fn date_fr() -> String {
    let now=Local::now();
    let weekdays=["lundi","mardi","mercredi","jeudi","vendredi","samedi","dimanche"];
    let months=["janvier","février","mars","avril","mai","juin","juillet","août","septembre","octobre","novembre","décembre"];
    format!("{} {} {}",weekdays[now.weekday().num_days_from_monday() as usize],now.day(),months[(now.month()-1) as usize])
}

fn range_caption(range:EnergyRange)->String {
    match range {
        EnergyRange::Today=>format!("Aujourd’hui · {}",date_fr()),
        EnergyRange::Yesterday=>{
            let date=Local::now().date_naive()-chrono::Days::new(1);
            let weekdays=["lundi","mardi","mercredi","jeudi","vendredi","samedi","dimanche"];
            let months=["janvier","février","mars","avril","mai","juin","juillet","août","septembre","octobre","novembre","décembre"];
            format!("Hier · {} {} {}",weekdays[date.weekday().num_days_from_monday() as usize],date.day(),months[(date.month()-1) as usize])
        }
        EnergyRange::Week=>"7 derniers jours".into(),
    }
}

fn statistic_points(data: &EnergyData, source_type: &str, field: &str, power: bool) -> Vec<(i64,f64)> {
    let ids = data.preferences["energy_sources"].as_array().into_iter().flatten()
        .filter(|source| source["type"] == source_type).filter_map(|source| source[field].as_str()).collect::<Vec<_>>();
    let mut points = BTreeMap::<i64,f64>::new();
    for id in ids {
        let statistics = if power { &data.power_statistics } else { &data.statistics };
        if let Some(rows) = statistics[id].as_array() {
            let value_key=if power {"mean"} else {"change"};
            for row in rows {
                let stamp=row["start"].as_i64().or_else(||row["start"].as_f64().map(|value|value as i64))
                    .map(|value|if value.abs()>100_000_000_000 {value/1000}else{value});
                if let (Some(stamp),Some(value))=(stamp,row[value_key].as_f64()) {*points.entry(stamp).or_default()+=value;}
            }
        }
    }
    points.into_iter().collect()
}

impl Default for HomeApp {
    fn default() -> Self {
        let mut settings = load_settings();
        if settings.servers.is_empty() && !settings.url.is_empty() {
            settings.servers.push(ServerProfile{name:"Mon serveur Home Assistant".into(),url:settings.url.clone()});
        }
        let selected=settings.servers.iter().find(|server|server.url==settings.active_server).or_else(||settings.servers.first()).cloned().unwrap_or_default();
        let url=if selected.url.is_empty(){settings.url.clone()}else{selected.url};
        let token=if url.trim_end_matches('/')==settings.url.trim_end_matches('/') && !settings.url.is_empty(){
            load_token(&url).or_else(||keyring::Entry::new(KEYRING_SERVICE,KEYRING_USER).and_then(|entry|entry.get_password()).ok()).unwrap_or_default()
        }else{load_token(&url).unwrap_or_default()};
        let range=if Local::now().hour()<4 {EnergyRange::Yesterday}else{EnergyRange::Today};
        let name=if selected.name.is_empty(){"Mon serveur Home Assistant".into()}else{selected.name};
        let mut app=Self { url:url.clone(), token, message: "Connecte Home Assistant pour charger les données Énergie.".into(), connected: false, data: EnergyData::default(), tab: Tab::Overview, devices: Vec::new(), device_filter:String::new(), device_message:String::new(), expanded_device:None, device_editor_id:String::new(), device_number_input:50.0, device_rgb_input:[255,255,255], device_hue_input:0.0, device_saturation_input:100.0, favorites:settings.favorites, area_filter:"Toutes les pièces".into(), favorites_only:false, selected_devices:Vec::new(), scenes:settings.scenes, scene_name_input:String::new(), timers:settings.timers, timer_minutes:30.0, action_history:settings.action_history, energy_alert_kwh:if settings.energy_alert_kwh>0.0{settings.energy_alert_kwh}else{10.0}, compact_cards:settings.compact_cards, device_areas:HashMap::new(), range, servers:settings.servers, server_name:name.clone(), server_name_input:name };
        if !app.url.trim().is_empty() && !app.token.trim().is_empty() {app.connect();}
        app
    }
}

impl HomeApp {
    fn save_current_server(&mut self)->Result<(),String>{
        if self.url.trim().is_empty(){return Err("Saisis l’adresse du serveur.".into());}
        let name=if self.server_name_input.trim().is_empty(){"Mon serveur Home Assistant"}else{self.server_name_input.trim()};
        if let Some(server)=self.servers.iter_mut().find(|server|server.url.trim_end_matches('/').eq_ignore_ascii_case(self.url.trim().trim_end_matches('/'))){server.name=name.into();server.url=self.url.trim().into();}
        else{self.servers.push(ServerProfile{name:name.into(),url:self.url.trim().into()});}
        self.server_name=name.into();
        save_settings(self)
    }

    fn select_server(&mut self,index:usize){
        if let Some(server)=self.servers.get(index).cloned(){
            self.url=server.url.clone();self.server_name=server.name.clone();self.server_name_input=server.name;
            self.token=load_token(&self.url).unwrap_or_default();self.connected=false;self.data=EnergyData::default();self.connect();
        }
    }

    fn connect(&mut self) {
        if self.url.trim().is_empty() || self.token.trim().is_empty() { self.message = "Renseigne l’adresse et le jeton d’accès.".into(); return; }
        self.message = "Chargement des statistiques d’énergie…".into();
        match load_energy_data(&self.url, &self.token, self.range) {
            Ok(data) => {
                self.devices=data.devices.iter().filter(|entity|is_device(entity)).cloned().collect();
                self.device_areas=self.devices.iter().filter_map(|entity|Some((entity["entity_id"].as_str()?.to_string(),entity["_maisonflux_area"].as_str().unwrap_or("Sans pièce").to_string()))).collect();
                self.data = data; self.connected = true;
                if let Err(error)=self.save_current_server(){self.message=format!("Connexion réussie; sauvegarde impossible : {error}");return;}
                self.message = format!("Données actualisées à {}", self.data.refreshed);
            }
            Err(error) => { self.connected = false; self.message = format!("Impossible de charger Énergie : {error}"); }
        }
    }

    fn control_device(&mut self, entity_id: &str, domain: &str, service: &str, extra:Value) {
        self.control_devices(&[entity_id.to_string()],domain,service,extra);
    }

    fn control_devices(&mut self, entity_ids:&[String], domain:&str, service:&str, extra:Value) {
        if entity_ids.is_empty(){return;}
        let mut payload=extra.as_object().cloned().unwrap_or_default();
        payload.insert("entity_id".into(),json!(entity_ids));
        let response=reqwest::blocking::Client::new()
            .post(format!("{}/api/services/{domain}/{service}",self.url.trim_end_matches('/')))
            .bearer_auth(&self.token).json(&Value::Object(payload)).send();
        match response {
            Ok(response) if response.status().is_success() => {
                self.device_message=format!("{} appareil(s) · commande {service} envoyée",entity_ids.len());
                self.action_history.insert(0,format!("{} · {} · {} appareil(s)",Local::now().format("%d/%m %H:%M"),service,entity_ids.len()));self.action_history.truncate(50);
                if let Ok(states)=reqwest::blocking::Client::new().get(format!("{}/api/states",self.url.trim_end_matches('/')))
                    .bearer_auth(&self.token).send().and_then(reqwest::blocking::Response::error_for_status)
                    .and_then(|response|response.json::<Vec<Value>>()) {self.devices=states.into_iter().filter(|entity|is_device(entity)).collect();}
                let _=save_settings(self);
            }
            Ok(response)=>{
                let status=response.status();
                let detail=response.text().unwrap_or_default();
                self.device_message=format!("Erreur {status} · {service} : {}",detail.chars().take(180).collect::<String>());
            }
            Err(error)=>self.device_message=format!("Erreur de connexion · {service} : {error}"),
        }
    }

    fn schedule_off(&mut self,entity_id:&str,name:&str,minutes:f64){
        self.timers.retain(|timer|timer.entity_id!=entity_id);
        self.timers.push(DeviceTimer{entity_id:entity_id.into(),name:name.into(),due_at:Local::now().timestamp()+(minutes.max(1.0)*60.0) as i64});
        self.device_message=format!("Extinction de {name} programmée dans {:.0} min",minutes.max(1.0));let _=save_settings(self);
    }

    fn create_scene(&mut self,name:&str,entity_ids:&[String]){
        if name.trim().is_empty()||entity_ids.is_empty(){self.device_message="Choisis un nom et au moins un appareil.".into();return;}
        let slug=name.chars().map(|ch|if ch.is_ascii_alphanumeric(){ch.to_ascii_lowercase()}else{'_'}).collect::<String>().split('_').filter(|part|!part.is_empty()).collect::<Vec<_>>().join("_");
        let scene_id=if slug.is_empty(){format!("maisonflux_{}",self.scenes.len()+1)}else{format!("maisonflux_{slug}")};
        let response=reqwest::blocking::Client::new().post(format!("{}/api/services/scene/create",self.url.trim_end_matches('/'))).bearer_auth(&self.token).json(&json!({"scene_id":scene_id,"snapshot_entities":entity_ids})).send();
        match response.and_then(reqwest::blocking::Response::error_for_status){
            Ok(_)=>{self.scenes.push(SavedScene{name:name.trim().into(),scene_id:scene_id.clone(),entity_ids:entity_ids.to_vec()});self.device_message=format!("Scène « {} » créée",name.trim());let _=save_settings(self);},
            Err(error)=>self.device_message=format!("Création de scène impossible : {error}"),
        }
    }

    fn bulk_control(&mut self,service:&str){
        let selected=self.selected_devices.clone();
        for domain in ["light","switch","cover"]{
            let ids=self.devices.iter().filter(|entity|selected.iter().any(|id|id==entity["entity_id"].as_str().unwrap_or(""))&&device_domain(entity)==domain).filter_map(|entity|entity["entity_id"].as_str().map(str::to_string)).collect::<Vec<_>>();
            if !ids.is_empty(){let command=if domain=="cover"{match service{"turn_on"|"cover_open"=>"open_cover","cover_close"=>"close_cover",_=>"close_cover"}}else{service};if service!="cover_open"&&service!="cover_close"||domain=="cover"{self.control_devices(&ids,domain,command,json!({}));}}
        }
        self.selected_devices.clear();
    }
}

fn device_domain(entity:&Value)->&str {entity["entity_id"].as_str().unwrap_or("").split('.').next().unwrap_or("")}
fn friendly_name(entity:&Value)->&str {entity["attributes"]["friendly_name"].as_str().unwrap_or(entity["entity_id"].as_str().unwrap_or("Appareil"))}
fn is_device(entity:&Value)->bool {matches!(device_domain(entity),"light"|"switch"|"cover") && !matches!(entity["state"].as_str().unwrap_or("unknown"),"unavailable"|"unknown")}
fn device_label(domain:&str)->&'static str {match domain {"light"=>"Lumière","switch"=>"Prise / interrupteur","cover"=>"Volet roulant","fan"=>"Ventilateur","climate"=>"Climatisation","lock"=>"Serrure","media_player"=>"Multimédia","vacuum"=>"Aspirateur",_=>"Appareil"}}
fn device_icon(ui:&mut egui::Ui,domain:&str,color:Color32){
    let (tile,_)=ui.allocate_exact_size(Vec2::splat(40.0),egui::Sense::hover());
    let painter=ui.painter_at(tile);let center=tile.center();let line=Stroke::new(1.7_f32,color);
    painter.rect_filled(tile,CornerRadius::same(11),color.gamma_multiply(0.13));
    match domain{
        "light"=>{
            painter.circle_stroke(Pos2::new(center.x,center.y-3.0),6.0,line);
            painter.line_segment([Pos2::new(center.x-3.5,center.y+2.0),Pos2::new(center.x-2.0,center.y+6.0)],line);
            painter.line_segment([Pos2::new(center.x+3.5,center.y+2.0),Pos2::new(center.x+2.0,center.y+6.0)],line);
            painter.line_segment([Pos2::new(center.x-2.0,center.y+6.0),Pos2::new(center.x+2.0,center.y+6.0)],line);
            painter.line_segment([Pos2::new(center.x-1.5,center.y+9.0),Pos2::new(center.x+1.5,center.y+9.0)],line);
        }
        "switch"=>{
            painter.rect_stroke(Rect::from_center_size(Pos2::new(center.x,center.y+2.0),Vec2::new(13.0,10.0)),CornerRadius::same(3),line,egui::StrokeKind::Inside);
            painter.line_segment([Pos2::new(center.x-3.0,center.y-8.0),Pos2::new(center.x-3.0,center.y-3.0)],line);
            painter.line_segment([Pos2::new(center.x+3.0,center.y-8.0),Pos2::new(center.x+3.0,center.y-3.0)],line);
            painter.line_segment([Pos2::new(center.x,center.y+7.0),Pos2::new(center.x,center.y+10.0)],line);
        }
        "cover"=>{
            let frame=Rect::from_center_size(center,Vec2::new(18.0,18.0));painter.rect_stroke(frame,CornerRadius::same(3),line,egui::StrokeKind::Inside);
            for x in [-5.0,0.0,5.0]{painter.line_segment([Pos2::new(center.x+x,center.y-6.0),Pos2::new(center.x+x,center.y+6.0)],line);}
        }
        "fan"=>{
            painter.circle_stroke(center,9.0,Stroke::new(1.3_f32,color.gamma_multiply(0.6)));
            for angle in [0.0_f32,std::f32::consts::TAU/3.0,std::f32::consts::TAU*2.0/3.0]{let end=center+Vec2::new(angle.cos(),angle.sin())*7.0;painter.line_segment([center,end],line);painter.circle_filled(end,2.0,color);}
            painter.circle_filled(center,2.1,color);
        }
        "climate"=>{
            for angle in [0.0_f32,std::f32::consts::FRAC_PI_3,std::f32::consts::FRAC_PI_3*2.0]{let d=Vec2::new(angle.cos(),angle.sin())*9.0;painter.line_segment([center-d,center+d],line);}
            painter.circle_filled(center,2.0,color);
        }
        "lock"=>{
            let shackle=(0..=12).map(|n|{let a=std::f32::consts::PI+n as f32*std::f32::consts::PI/12.0;Pos2::new(center.x+a.cos()*6.0,center.y-2.0+a.sin()*6.0)}).collect::<Vec<_>>();
            painter.add(egui::Shape::line(shackle,line));
            painter.rect_filled(Rect::from_center_size(Pos2::new(center.x,center.y+5.0),Vec2::new(16.0,12.0)),CornerRadius::same(3),color);
            painter.circle_filled(Pos2::new(center.x,center.y+4.0),1.5,PANEL);
        }
        "media_player"=>{
            painter.rect_stroke(Rect::from_center_size(Pos2::new(center.x,center.y-1.0),Vec2::new(19.0,14.0)),CornerRadius::same(3),line,egui::StrokeKind::Inside);
            painter.line_segment([Pos2::new(center.x-4.0,center.y+9.0),Pos2::new(center.x+4.0,center.y+9.0)],line);
            painter.line_segment([Pos2::new(center.x,center.y+6.0),Pos2::new(center.x,center.y+9.0)],line);
        }
        "vacuum"=>{
            painter.circle_stroke(center,9.0,line);painter.circle_filled(center,2.0,color);
            painter.circle_stroke(Pos2::new(center.x+5.0,center.y-5.0),1.5,line);
        }
        _=>{painter.circle_filled(center,4.0,color);},
    }
}
fn human_state(state:&str)->&'static str {match state {"on"=>"Allumé","off"=>"Éteint","open"=>"Ouvert","closed"=>"Fermé","opening"=>"En ouverture","closing"=>"En fermeture","locked"=>"Verrouillé","unlocked"=>"Déverrouillé","playing"=>"En lecture","paused"=>"En pause","unavailable"=>"Indisponible","unknown"=>"Inconnu",_=>"Actif"}}
fn device_detail(entity:&Value,domain:&str)->Option<String>{
    let attrs=&entity["attributes"];
    match domain {
        "light"=>number(&attrs["brightness"]).map(|v|format!("{:.0} %",(v/255.0*100.0).round())),
        "cover"=>number(&attrs["current_position"]).map(|v|format!("Position · {:.0} %",v)),
        "fan"=>number(&attrs["percentage"]).map(|v|format!("Vitesse · {:.0} %",v)),
        "climate"=>number(&attrs["current_temperature"]).map(|v|format!("Ambiante · {v:.1} °C")),
        "media_player"=>number(&attrs["volume_level"]).map(|v|format!("Volume · {:.0} %",v*100.0)),
        "vacuum"=>number(&attrs["battery_level"]).map(|v|format!("Batterie · {:.0} %",v)),
        _=>None,
    }
}
fn hsv_rgb(hue:f32,saturation:f32)->[u8;3]{
    let c=saturation.clamp(0.0,1.0);let h=hue.rem_euclid(360.0)/60.0;let x=c*(1.0-(h.rem_euclid(2.0)-1.0).abs());let m=1.0-c;
    let (r,g,b)=match h as u32{0=>(c,x,0.0),1=>(x,c,0.0),2=>(0.0,c,x),3=>(0.0,x,c),4=>(x,0.0,c),_=>(c,0.0,x)};
    [r+m,g+m,b+m].map(|v|(v.clamp(0.0,1.0)*255.0).round() as u8)
}
fn rgb_hsv(rgb:[u8;3])->(f32,f32){
    let [r,g,b]=rgb.map(|v|v as f32/255.0);let max=r.max(g).max(b);let min=r.min(g).min(b);let delta=max-min;
    let hue=if delta==0.0{0.0}else if max==r{60.0*((g-b)/delta).rem_euclid(6.0)}else if max==g{60.0*((b-r)/delta+2.0)}else{60.0*((r-g)/delta+4.0)};
    (hue,if max==0.0{0.0}else{delta/max})
}
fn paint_color_wheel(ui:&mut egui::Ui,rgb:&mut [u8;3])->bool{
    let size=208.0;let (rect,_)=ui.allocate_exact_size(Vec2::splat(size),egui::Sense::hover());
    let response=ui.interact(rect,ui.id().with("maisonflux_color_wheel"),egui::Sense::click_and_drag());
    let center=rect.center();let radius=size*0.47;let painter=ui.painter_at(rect);
    let mut mesh=egui::Mesh::default();let center_idx=mesh.vertices.len() as u32;mesh.colored_vertex(center,Color32::WHITE);
    for i in 0..96{let a0=std::f32::consts::TAU*i as f32/96.0;let a1=std::f32::consts::TAU*(i+1) as f32/96.0;
        let p0=center+Vec2::new(a0.cos(),a0.sin())*radius;let p1=center+Vec2::new(a1.cos(),a1.sin())*radius;
        let c0=Color32::from_rgb(hsv_rgb(a0.to_degrees(),1.0)[0],hsv_rgb(a0.to_degrees(),1.0)[1],hsv_rgb(a0.to_degrees(),1.0)[2]);
        let c1=Color32::from_rgb(hsv_rgb(a1.to_degrees(),1.0)[0],hsv_rgb(a1.to_degrees(),1.0)[1],hsv_rgb(a1.to_degrees(),1.0)[2]);
        let i0=mesh.vertices.len() as u32;mesh.colored_vertex(p0,c0);let i1=mesh.vertices.len() as u32;mesh.colored_vertex(p1,c1);mesh.add_triangle(center_idx,i0,i1);
    }
    painter.add(egui::Shape::mesh(mesh));
    let pointer=response.interact_pointer_pos().or_else(||ui.input(|input|input.pointer.hover_pos()));
    let pointer_event=ui.input(|input|input.pointer.button_pressed(egui::PointerButton::Primary)||input.pointer.button_down(egui::PointerButton::Primary)||input.pointer.button_released(egui::PointerButton::Primary));
    let pointer_committed=ui.input(|input|input.pointer.button_released(egui::PointerButton::Primary));
    let mut inside=false;
    if let Some(p)=pointer.filter(|p|rect.contains(*p)) {
        let delta=p-center;inside=delta.length()<=radius;
        if inside&&(pointer_event||response.clicked()||response.dragged()||response.drag_stopped()) {let saturation=(delta.length()/radius).clamp(0.0,1.0);*rgb=hsv_rgb(delta.y.atan2(delta.x).to_degrees(),saturation);}
    }
    let (hue,saturation)=rgb_hsv(*rgb);let angle=hue.to_radians();let marker=center+Vec2::new(angle.cos(),angle.sin())*(radius*saturation);
    painter.circle_filled(marker,7.0,Color32::WHITE);painter.circle_stroke(marker,7.0,Stroke::new(2.0_f32,BG));
    inside&&(pointer_committed||response.clicked()||response.drag_stopped())
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: String, note: &str, color: Color32) {
    egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(18)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui, |ui| {
                ui.set_min_height(102.0);
        ui.label(egui::RichText::new(label.to_uppercase()).size(11.0).strong().color(MUTED));
        ui.add_space(8.0);
        ui.label(egui::RichText::new(value).size(25.0).strong().color(color));
        ui.label(egui::RichText::new(note).size(11.0).color(MUTED));
    });
}

fn pill(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    ui.selectable_label(selected, egui::RichText::new(label).size(12.0).strong()).clicked()
}

fn action_button(ui:&mut egui::Ui,label:&str)->bool {
    ui.add(egui::Button::new(egui::RichText::new(label).size(11.0).strong().color(Color32::WHITE))
        .fill(CYAN).corner_radius(CornerRadius::same(9))).clicked()
}

fn nav_icon(painter:&egui::Painter,rect:Rect,tab:Tab,color:Color32){
    let c=rect.center();let s=Stroke::new(1.7_f32,color);
    match tab{
        Tab::Overview=>{
            let roof=[Pos2::new(c.x-8.0,c.y),Pos2::new(c.x,c.y-7.0),Pos2::new(c.x+8.0,c.y),Pos2::new(c.x+8.0,c.y+8.0),Pos2::new(c.x-8.0,c.y+8.0),Pos2::new(c.x-8.0,c.y)];
            painter.add(egui::Shape::line(roof.to_vec(),s));
            painter.line_segment([Pos2::new(c.x-2.0,c.y+8.0),Pos2::new(c.x-2.0,c.y+2.0)],s);
            painter.line_segment([Pos2::new(c.x+2.0,c.y+8.0),Pos2::new(c.x+2.0,c.y+2.0)],s);
            painter.line_segment([Pos2::new(c.x-2.0,c.y+2.0),Pos2::new(c.x+2.0,c.y+2.0)],s);
        }
        Tab::Electricity=>{
            let bolt=[Pos2::new(c.x+2.0,c.y-10.0),Pos2::new(c.x-6.0,c.y+1.0),Pos2::new(c.x-1.0,c.y+1.0),Pos2::new(c.x-3.0,c.y+10.0),Pos2::new(c.x+6.0,c.y-2.0),Pos2::new(c.x+1.0,c.y-2.0),Pos2::new(c.x+2.0,c.y-10.0)];
            painter.add(egui::Shape::line(bolt.to_vec(),Stroke::new(2.0_f32,color)));
        }
        Tab::Now=>{
            let wave=[Pos2::new(c.x-9.0,c.y+1.0),Pos2::new(c.x-5.0,c.y+1.0),Pos2::new(c.x-2.5,c.y-5.0),Pos2::new(c.x+1.0,c.y+7.0),Pos2::new(c.x+4.0,c.y-2.0),Pos2::new(c.x+6.0,c.y+1.0),Pos2::new(c.x+9.0,c.y+1.0)];
            painter.add(egui::Shape::line(wave.to_vec(),s));
        }
        Tab::Devices=>{
            for row in 0..2{for col in 0..2{
                let square=Rect::from_min_size(Pos2::new(c.x-8.0+col as f32*10.0,c.y-8.0+row as f32*10.0),Vec2::new(6.0,6.0));
                painter.rect_stroke(square,CornerRadius::same(2),s,egui::StrokeKind::Inside);
            }}
        }
        Tab::Settings=>{
            for (offset,handle) in [(-6.0, -3.0),(0.0,4.0),(6.0,-1.0)]{
                let y=c.y+offset;
                painter.line_segment([Pos2::new(c.x-9.0,y),Pos2::new(c.x+9.0,y)],Stroke::new(1.4_f32,color.gamma_multiply(0.75)));
                painter.circle_filled(Pos2::new(c.x+handle,y),2.3,PANEL);
                painter.circle_stroke(Pos2::new(c.x+handle,y),2.3,s);
            }
        }
    }
}

fn cubic_point(a:Pos2,b:Pos2,c:Pos2,d:Pos2,t:f32)->Pos2 {
    let u=1.0-t;
    Pos2::new(u*u*u*a.x+3.0*u*u*t*b.x+3.0*u*t*t*c.x+t*t*t*d.x,
        u*u*u*a.y+3.0*u*u*t*b.y+3.0*u*t*t*c.y+t*t*t*d.y)
}

fn flow_icon(painter:&egui::Painter,center:Pos2,index:usize,color:Color32){
    let stroke=Stroke::new(1.8_f32,color);
    match index {
        0=>{
            let p=[Pos2::new(center.x-4.0,center.y-11.0),Pos2::new(center.x+3.0,center.y-2.0),Pos2::new(center.x-2.0,center.y-2.0),Pos2::new(center.x+4.0,center.y+10.0),Pos2::new(center.x-5.0,center.y+1.0),Pos2::new(center.x,center.y+1.0),Pos2::new(center.x-4.0,center.y-11.0)];
            painter.add(egui::Shape::line(p.to_vec(),stroke));
        }
        1=>{
            painter.circle_stroke(center,5.0,stroke);
            for n in 0..8 {let a=n as f32*std::f32::consts::TAU/8.0;let dir=Vec2::new(a.cos(),a.sin());painter.line_segment([center+dir*8.0,center+dir*11.0],stroke);}
        }
        2=>{
            let roof=[Pos2::new(center.x-10.0,center.y),Pos2::new(center.x,center.y-9.0),Pos2::new(center.x+10.0,center.y),Pos2::new(center.x+10.0,center.y+9.0),Pos2::new(center.x-10.0,center.y+9.0),Pos2::new(center.x-10.0,center.y)];
            painter.add(egui::Shape::line(roof.to_vec(),stroke));
            painter.line_segment([Pos2::new(center.x-3.0,center.y+9.0),Pos2::new(center.x-3.0,center.y+2.0)],stroke);
            painter.line_segment([Pos2::new(center.x+3.0,center.y+9.0),Pos2::new(center.x+3.0,center.y+2.0)],stroke);
            painter.line_segment([Pos2::new(center.x-3.0,center.y+2.0),Pos2::new(center.x+3.0,center.y+2.0)],stroke);
        }
        _=>{
            let body=Rect::from_center_size(center,Vec2::new(17.0,19.0));
            painter.rect_stroke(body,CornerRadius::same(3),stroke,egui::StrokeKind::Inside);
            painter.rect_filled(Rect::from_center_size(Pos2::new(center.x,center.y-11.0),Vec2::new(7.0,3.0)),CornerRadius::same(1),color);
            painter.rect_filled(Rect::from_min_size(Pos2::new(center.x-5.0,center.y-5.0),Vec2::new(10.0,9.0)),CornerRadius::same(2),color.gamma_multiply(0.55));
        }
    }
}

fn draw_flow(ui: &mut egui::Ui, data: &EnergyData, live:bool) {
    let ctx=ui.ctx().clone();ctx.request_repaint_after(std::time::Duration::from_millis(50));
    let phase=ctx.input(|input|input.time);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 300.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let center=rect.center();
    let (solar,grid,grid_export,battery_in,battery_out,home)=if live {
        let solar=live_rate_watts(data,"solar").unwrap_or(0.0)/1000.0;
        let grid=live_rate_watts(data,"grid").unwrap_or(0.0)/1000.0;
        let battery=live_rate_watts(data,"battery").unwrap_or(0.0)/1000.0;
        let home=live_rate_watts(data,"home").unwrap_or(solar+grid+battery).max(0.0);
        (solar,grid.max(0.0),(-grid).max(0.0),(-battery).max(0.0),battery.max(0.0),home)
    }else{
        let solar=energy_sum(data,"solar","stat_energy_from");
        let grid=energy_sum(data,"grid","stat_energy_from");
        let grid_export=energy_sum(data,"grid","stat_energy_to");
        let battery_in=energy_sum(data,"battery","stat_energy_to");
        let battery_out=energy_sum(data,"battery","stat_energy_from");
        let home=energy_sum(data,"home","stat_energy_to");
        (solar,grid,grid_export,battery_in,battery_out,if home>0.0{home}else{(solar+grid+battery_out-grid_export-battery_in).max(0.0)})
    };
    let positions=[Pos2::new(rect.left()+82.0,center.y),Pos2::new(center.x,rect.top()+49.0),Pos2::new(rect.right()-82.0,center.y),Pos2::new(center.x,rect.bottom()-55.0)];
    let labels=["RÉSEAU","SOLAIRE","MAISON","BATTERIE"];
    let colors=[BLUE,ORANGE,CYAN,PURPLE];
    let values=[if grid_export>grid{grid_export}else{grid},solar,home,(battery_out-battery_in).abs()];
    let radii=[37.0_f32,37.0,43.0,37.0];

    for index in [0_usize,1,3] {
        let reverse=match index{0=>grid_export>grid,3=>battery_in>battery_out,_=>false};
        let (origin,destination)=if reverse{(positions[2],positions[index])}else{(positions[index],positions[2])};
        let direct=(destination-origin).normalized();
        let normal=Vec2::new(-direct.y,direct.x);
        let start=origin+direct*(radii[index]+5.0);
        let end=destination-direct*(radii[2]+5.0);
        let delta=end-start;
        let bow=if index==1{8.0}else if index==3{-8.0}else{0.0};
        let c1=start+delta*0.34+normal*bow;
        let c2=start+delta*0.66+normal*bow;
        let route=(0..=40).map(|step|cubic_point(start,c1,c2,end,step as f32/40.0)).collect::<Vec<_>>();
        painter.add(egui::Shape::line(route.clone(),Stroke::new(1.2_f32,BORDER.gamma_multiply(0.9))));
        let active=if live{values[index]>0.008}else{values[index]>0.005};
        if active {
            let progress=(phase*0.12+index as f64*0.27).fract() as f32;
            let tail=(progress-0.13).max(0.0);
            let streak=(0..=10).map(|n|cubic_point(start,c1,c2,end,tail+(progress-tail)*n as f32/10.0)).collect::<Vec<_>>();
            painter.add(egui::Shape::line(streak.clone(),Stroke::new(5.5_f32,colors[index].gamma_multiply(0.12))));
            for segment in 0..streak.len()-1 {
                let alpha=55+segment as u8*17;
                painter.line_segment([streak[segment],streak[segment+1]],Stroke::new(1.7_f32,Color32::from_rgba_unmultiplied(colors[index].r(),colors[index].g(),colors[index].b(),alpha)));
            }
            painter.circle_filled(cubic_point(start,c1,c2,end,progress),2.3,colors[index]);
        }
    }

    for index in 0..4 {
        let pos=positions[index];let color=colors[index];let radius=radii[index];
        painter.circle_filled(pos,radius+5.0,PANEL_ALT);
        painter.circle_filled(pos,radius,PANEL);
        painter.circle_stroke(pos,radius,Stroke::new(1.35_f32,color.gamma_multiply(0.78)));
        flow_icon(&painter,pos+Vec2::new(0.0,-8.0),index,color);
        let value=if live {
            let watts=values[index]*1000.0;
            if watts>=1000.0{format!("{:.1} kW",watts/1000.0)}else{format!("{watts:.0} W")}
        }else{format!("{:.2} kWh",values[index])};
        painter.text(pos+Vec2::new(0.0,16.0),egui::Align2::CENTER_CENTER,value,FontId::proportional(10.5),TEXT);
        painter.text(pos+Vec2::new(0.0,radius+15.0),egui::Align2::CENTER_CENTER,labels[index],FontId::proportional(9.0),MUTED);
    }
}

fn draw_chart(ui: &mut egui::Ui, data: &EnergyData, height: f32, power: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let plot = Rect::from_min_max(rect.min+Vec2::new(48.0,15.0), rect.max-Vec2::new(14.0,29.0));
    let series = if power {
        vec![("Solaire", "solar", "stat_rate", ORANGE, 1.0), ("Réseau", "grid", "stat_rate", BLUE, 1.0), ("Batterie", "battery", "stat_rate", CYAN, 1.0)]
    } else {
        vec![("Maison", "home", "stat_energy_to", CYAN, 1.0), ("Solaire", "solar", "stat_energy_from", ORANGE, 1.0), ("Réseau", "grid", "stat_energy_from", BLUE, 1.0), ("Batterie", "battery", "stat_energy_from", CYAN, 1.0), ("Export", "grid", "stat_energy_to", PURPLE, -1.0), ("Charge batterie", "battery", "stat_energy_to", PINK, -1.0)]
    };
    let values=series.iter().map(|(name,kind,key,color,sign)|(*name,statistic_points(data,kind,key,power).into_iter().map(|(stamp,value)|(stamp,value*sign)).collect::<Vec<_>>(),*color)).collect::<Vec<_>>();
    let largest=values.iter().flat_map(|(_,points,_)|points.iter().map(|(_,value)|value.abs())).fold(0.25_f64,f64::max);
    let maximum=(largest*1.12).max(1.0);
    let minimum=if power {0.0}else{-maximum*0.32};
    let y_of=|value:f64|plot.bottom()-((value-minimum)/(maximum-minimum)) as f32*plot.height();
    let x_of=|stamp:i64|plot.left()+((stamp-data.period_start) as f64/(data.period_end-data.period_start).max(1) as f64).clamp(0.0,1.0) as f32*plot.width();
    for n in 0..5 {
        let fraction=n as f64/4.0;
        let value=maximum-(maximum-minimum)*fraction;
        let y=plot.top()+plot.height()*fraction as f32;
        painter.line_segment([Pos2::new(plot.left(),y),Pos2::new(plot.right(),y)],Stroke::new(1.0_f32,GRID_LINE));
        let label=if power {format!("{value:.1}")}else{format!("{value:.1}")};
        painter.text(Pos2::new(plot.left()-9.0,y),egui::Align2::RIGHT_CENTER,label,FontId::proportional(10.0),MUTED);
    }
    let zero_y=y_of(0.0);
    painter.line_segment([Pos2::new(plot.left(),zero_y),Pos2::new(plot.right(),zero_y)],Stroke::new(1.2_f32,MUTED.gamma_multiply(0.65)));
    let span=data.period_end-data.period_start;
    for n in 0..5 {
        let fraction=n as f64/4.0;
        let x=plot.left()+plot.width()*fraction as f32;
        let label=if span>36*3600 {
            Local.timestamp_opt(data.period_start+(span as f64*fraction) as i64,0).single().map(|date|date.format("%d %b").to_string()).unwrap_or_default()
        }else{
            Local.timestamp_opt(data.period_start+(span as f64*fraction) as i64,0).single()
                .map(|date|if span>=23*3600 && n==4 {"24:00".into()} else {date.format("%H:%M").to_string()})
                .unwrap_or_default()
        };
        painter.line_segment([Pos2::new(x,plot.top()),Pos2::new(x,plot.bottom())],Stroke::new(1.0_f32,GRID_LINE.gamma_multiply(0.65)));
        painter.text(Pos2::new(x,plot.bottom()+15.0),egui::Align2::CENTER_CENTER,label,FontId::proportional(10.0),MUTED);
    }
    let mut has_data=false;
    for (_,points,color) in values {
        if points.is_empty(){continue;}
        has_data=true;
        let path=points.iter().map(|(stamp,value)|Pos2::new(x_of(*stamp),y_of(*value))).collect::<Vec<_>>();
        if path.len()>1 {
            let mut smooth=vec![path[0]];
            for pair in path.windows(2) {
                let a=pair[0];let b=pair[1];
                let c1=Pos2::new(a.x+(b.x-a.x)/3.0,a.y);
                let c2=Pos2::new(a.x+(b.x-a.x)*2.0/3.0,b.y);
                for step in 1..=8 {
                    let t=step as f32/8.0;let u=1.0-t;
                    smooth.push(Pos2::new(u*u*u*a.x+3.0*u*u*t*c1.x+3.0*u*t*t*c2.x+t*t*t*b.x,u*u*u*a.y+3.0*u*u*t*c1.y+3.0*u*t*t*c2.y+t*t*t*b.y));
                }
            }
            for segment in smooth.windows(2) {
                let area=vec![segment[0],segment[1],Pos2::new(segment[1].x,zero_y),Pos2::new(segment[0].x,zero_y)];
                painter.add(egui::Shape::convex_polygon(area,Color32::from_rgba_unmultiplied(color.r(),color.g(),color.b(),18),Stroke::NONE));
            }
            painter.add(egui::Shape::line(smooth,Stroke::new(2.6_f32,color)));
        }else if let Some(point)=path.first(){painter.circle_filled(*point,3.0,color);}
    }
    if !has_data {
        painter.text(plot.center(),egui::Align2::CENTER_CENTER,"Aucun relevé sur cette période",FontId::proportional(13.0),MUTED);
    }
    let unit=if power {"kW"}else{"kWh"};
    painter.text(rect.left_top()+Vec2::new(7.0,0.0),egui::Align2::LEFT_TOP,unit,FontId::proportional(10.0),MUTED);
}

impl eframe::App for HomeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.timers.is_empty(){
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            let now=Local::now().timestamp();let expired=self.timers.iter().filter(|timer|timer.due_at<=now).cloned().collect::<Vec<_>>();
            if !expired.is_empty(){self.timers.retain(|timer|timer.due_at>now);for timer in expired{let domain=timer.entity_id.split('.').next().unwrap_or("light").to_string();self.control_device(&timer.entity_id,&domain,"turn_off",json!({}));}let _=save_settings(self);}
        }
        ctx.set_visuals(egui::Visuals::dark());
        ctx.style_mut(|style| {
            style.spacing.item_spacing=Vec2::new(14.0,12.0);
            style.spacing.button_padding=Vec2::new(13.0,9.0);
            style.visuals.widgets.inactive.corner_radius=CornerRadius::same(10);
            style.visuals.widgets.hovered.corner_radius=CornerRadius::same(10);
            style.visuals.widgets.active.corner_radius=CornerRadius::same(10);
        });
        egui::SidePanel::left("rail").exact_width(224.0).frame(egui::Frame::new().fill(Color32::from_rgb(12,18,21))).show(ctx, |ui| {
            ui.add_space(21.0);
            ui.horizontal(|ui| {
                egui::Frame::new().fill(CYAN).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::symmetric(8,5)).show(ui,|ui|{ui.label(egui::RichText::new("MF").size(14.0).strong().color(Color32::WHITE));});
                ui.vertical(|ui| { ui.label(egui::RichText::new("MAISONFLUX").size(15.0).strong().color(TEXT)); ui.label(egui::RichText::new("ÉNERGIE & HABITAT").size(9.0).color(MUTED)); });
            });
            ui.add_space(28.0);
            ui.label(egui::RichText::new("MA MAISON").size(10.0).strong().color(MUTED));
            ui.add_space(10.0);
            for (tab,label) in [(Tab::Overview,"Résumé"),(Tab::Electricity,"Électricité"),(Tab::Now,"Maintenant"),(Tab::Devices,"Appareils"),(Tab::Settings,"Paramètres")] {
                let selected = self.tab == tab;
                let (response,painter)=ui.allocate_painter(Vec2::new(ui.available_width(),44.0),egui::Sense::click());
                let row=response.rect;
                let label_color=if selected{CYAN}else{TEXT.gamma_multiply(0.78)};
                if selected||response.hovered(){painter.rect_filled(row,CornerRadius::same(10),if selected{Color32::from_rgb(27,43,43)}else{PANEL.gamma_multiply(0.7)});}
                if selected{painter.rect_filled(Rect::from_min_size(Pos2::new(row.left()+2.0,row.center().y-9.0),Vec2::new(3.0,18.0)),CornerRadius::same(2),CYAN);}
                nav_icon(&painter,Rect::from_center_size(Pos2::new(row.left()+31.0,row.center().y),Vec2::splat(22.0)),tab,label_color);
                painter.text(Pos2::new(row.left()+53.0,row.center().y),egui::Align2::LEFT_CENTER,label,FontId::proportional(14.0),label_color);
                if response.clicked(){self.tab=tab;}
                ui.add_space(3.0);
            }
            ui.with_layout(egui::Layout::bottom_up(Align::Min),|ui| {
                ui.label(egui::RichText::new("DONNÉES HOME ASSISTANT").size(9.0).strong().color(MUTED));
                ui.horizontal(|ui| { let color=if self.connected {CYAN} else {MUTED}; ui.label(egui::RichText::new("●").color(color)); ui.label(egui::RichText::new(if self.connected {"Synchronisé"} else {"En attente de connexion"}).size(11.0).color(TEXT.gamma_multiply(0.85))); });
                ui.add_space(12.0);
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(26))).show(ctx,|ui| {
            ui.horizontal(|ui| {
                let title_tab=self.tab;let (icon_response,icon_painter)=ui.allocate_painter(Vec2::splat(34.0),egui::Sense::hover());icon_painter.circle_filled(icon_response.rect.center(),17.0,PANEL_ALT);nav_icon(&icon_painter,Rect::from_center_size(icon_response.rect.center(),Vec2::splat(20.0)),title_tab,CYAN);
                ui.add_space(5.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(match self.tab {Tab::Overview=>"Vue d’ensemble",Tab::Electricity=>"Électricité",Tab::Now=>"Maintenant",Tab::Devices=>"Tes appareils",Tab::Settings=>"Paramètres"}).size(27.0).strong().color(TEXT));
                    ui.label(egui::RichText::new(range_caption(self.range)).size(12.0).color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {
                    if ui.button("↻  Actualiser").clicked() { self.connect(); }
                    let connected= self.connected;
                    ui.label(egui::RichText::new(if connected {"● EN DIRECT"} else {"○ HORS LIGNE"}).size(10.0).strong().color(if connected {CYAN} else {MUTED}));
                });
            });
            ui.add_space(14.0);
            if self.tab!=Tab::Settings {
                egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(14,10)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui|{
                    ui.horizontal(|ui|{ui.label(egui::RichText::new("SERVEUR ACTIF").size(10.0).strong().color(MUTED));ui.label(egui::RichText::new(format!("{}  ·  {}",self.server_name,self.url)).size(11.0).color(TEXT));if action_button(ui,"Gérer les serveurs"){self.tab=Tab::Settings;}});
                });
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(&self.message).size(11.0).color(MUTED));
            ui.add_space(7.0);
            ui.horizontal(|ui|{
                ui.label(egui::RichText::new("PÉRIODE").size(10.0).strong().color(MUTED));
                for range in [EnergyRange::Today,EnergyRange::Yesterday,EnergyRange::Week] {
                    let selected=self.range==range;
                    if ui.selectable_label(selected,egui::RichText::new(range.label()).size(11.0).strong()).clicked() && !selected {
                        self.range=range;
                        if self.connected {self.connect();}
                    }
                }
            });
            ui.add_space(9.0);

            egui::ScrollArea::vertical().show(ui,|ui| {
                let solar=energy_sum(&self.data,"solar","stat_energy_from");
                let grid=energy_sum(&self.data,"grid","stat_energy_from");
                let house={ let value=energy_sum(&self.data,"home","stat_energy_to"); if value>0.0 {value} else {(solar+grid+energy_sum(&self.data,"battery","stat_energy_from")-energy_sum(&self.data,"grid","stat_energy_to")-energy_sum(&self.data,"battery","stat_energy_to")).max(0.0)} };
                let battery_out=energy_sum(&self.data,"battery","stat_energy_from");
                match self.tab {
                    Tab::Overview => {
                        if self.range==EnergyRange::Today&&house>=self.energy_alert_kwh {egui::Frame::new().fill(Color32::from_rgb(63,39,36)).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(14,10)).show(ui,|ui|{ui.label(egui::RichText::new(format!("⚠ Seuil énergie dépassé · {:.1} kWh / {:.0} kWh",house,self.energy_alert_kwh)).strong().color(Color32::from_rgb(255,176,132)));});ui.add_space(10.0);}
                        ui.columns(4,|cols| {
                            stat_card(&mut cols[0],"Consommation maison",fmt_kwh(house),"énergie consommée",CYAN);
                            stat_card(&mut cols[1],"Production solaire",fmt_kwh(solar),"énergie produite",ORANGE);
                            stat_card(&mut cols[2],"Depuis le réseau",fmt_kwh(grid),"électricité importée",BLUE);
                            stat_card(&mut cols[3],"Coût net",fmt_eur(money(&self.data)),"coût moins revente",PINK);
                        });
                        ui.add_space(14.0);
                        ui.columns(2,|cols| {
                            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(&mut cols[0],|ui| {
                                ui.horizontal(|ui| {ui.label(egui::RichText::new("Flux d’énergie").size(17.0).strong().color(TEXT)); ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {ui.label(egui::RichText::new(self.range.label().to_uppercase()).size(9.0).strong().color(MUTED));});});
                            ui.add_space(5.0); draw_flow(ui,&self.data,false);
                            });
                            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(&mut cols[1],|ui| {
                                ui.horizontal(|ui| {ui.label(egui::RichText::new("Répartition").size(17.0).strong().color(TEXT)); ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {ui.label(egui::RichText::new(fmt_kwh(house)).strong().color(CYAN));});});
                                ui.add_space(13.0);
                                energy_row(ui,"Solaire",solar,ORANGE,house);
                                energy_row(ui,"Réseau",grid,BLUE,house);
                                energy_row(ui,"Batterie",battery_out,CYAN,house);
                                ui.add_space(12.0);
                                ui.separator();
                                let battery_in=energy_sum(&self.data,"battery","stat_energy_to");
                                energy_row(ui,"Batterie chargée",battery_in,PINK,battery_in.max(1.0));
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new("Valeurs calculées à partir des sources configurées dans Énergie.").size(10.0).color(MUTED));
                            });
                        });
                    }
                    Tab::Electricity => {
                        ui.columns(3,|cols| {
                            stat_card(&mut cols[0],"Consommation",fmt_kwh(house),"depuis minuit",CYAN);
                            stat_card(&mut cols[1],"Production solaire",fmt_kwh(solar),"depuis minuit",ORANGE);
                            stat_card(&mut cols[2],"Coût électricité",fmt_eur(money(&self.data)),"coût net estimé",PINK);
                        });
                        ui.add_space(14.0);
                        egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui| {
                            ui.horizontal(|ui| {ui.label(egui::RichText::new("Électricité sur la journée").size(17.0).strong().color(TEXT));ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {pill(ui,"kWh",true);});});
                            ui.add_space(10.0);draw_chart(ui,&self.data,300.0,false);
                            ui.horizontal_wrapped(|ui| {legend(ui,"Maison",CYAN);legend(ui,"Solaire",ORANGE);legend(ui,"Réseau",BLUE);legend(ui,"Batterie",CYAN);legend(ui,"Exporté",PURPLE);});
                        });
                        ui.add_space(14.0);
                        egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui| {
                            ui.label(egui::RichText::new("Sources d’électricité").size(17.0).strong().color(TEXT));
                            ui.add_space(8.0);
                            for (name,value) in source_values(&self.data,"grid","stat_energy_from") { source_row(ui,&name,"Importation réseau",value,BLUE,fmt_eur(money(&self.data))); }
                            for (name,value) in source_values(&self.data,"solar","stat_energy_from") { source_row(ui,&name,"Production solaire",value,ORANGE,"—".into()); }
                            if source_values(&self.data,"grid","stat_energy_from").is_empty() && source_values(&self.data,"solar","stat_energy_from").is_empty() {ui.label(egui::RichText::new("Configure d’abord des sources dans le tableau Énergie de Home Assistant.").color(MUTED));}
                        });
                    }
                    Tab::Now => {
                        let house_power=live_power(&self.data,"home");
                        let house_note=if house_power.starts_with('~') {"estimation depuis les flux HA"} else if house_power=="— W" {"ajoute un capteur de puissance dans Énergie"} else {"mesure instantanée"};
                        ui.columns(3,|cols| {
                            stat_card(&mut cols[0],"Puissance maison",house_power,house_note,CYAN);
                            stat_card(&mut cols[1],"Puissance solaire",live_power(&self.data,"solar"),"production actuelle",ORANGE);
                            stat_card(&mut cols[2],"Batterie",live_battery(&self.data),"état de charge",PURPLE);
                        });
                        ui.add_space(14.0);
                        egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui|{
                            ui.horizontal(|ui|{ui.label(egui::RichText::new("Flux d’électricité en direct").size(17.0).strong().color(TEXT));ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui|{ui.label(egui::RichText::new("WATTS INSTANTANÉS").size(9.0).strong().color(MUTED));});});
                            ui.add_space(2.0);draw_flow(ui,&self.data,true);
                        });
                        ui.add_space(14.0);
                        egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(16)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui| {
                            ui.label(egui::RichText::new("Profil de puissance").size(17.0).strong().color(TEXT));
                            ui.label(egui::RichText::new("Puissance actuelle et évolution récente").size(11.0).color(MUTED));
                            ui.add_space(10.0);draw_chart(ui,&self.data,300.0,true);
                            ui.horizontal_wrapped(|ui| {legend(ui,"Solaire",ORANGE);legend(ui,"Réseau",BLUE);legend(ui,"Batterie",CYAN);});
                        });
                    }
                    Tab::Devices => {
                        let mut areas=self.device_areas.values().cloned().collect::<Vec<_>>();areas.sort();areas.dedup();
                        let mut group_action=None;
                        ui.horizontal_wrapped(|ui|{
                            ui.label(egui::RichText::new(format!("{} appareils",self.devices.len())).size(13.0).color(MUTED));
                            if ui.selectable_label(self.favorites_only,egui::RichText::new("★ Favoris").color(if self.favorites_only{ORANGE}else{TEXT})).clicked(){self.favorites_only=!self.favorites_only;}
                            egui::ComboBox::from_id_salt("device_area_filter").selected_text(format!("⌂ {}",self.area_filter)).show_ui(ui,|ui|{ui.selectable_value(&mut self.area_filter,"Toutes les pièces".into(),"Toutes les pièces");for area in &areas{ui.selectable_value(&mut self.area_filter,area.clone(),area);}});
                            ui.add(egui::TextEdit::singleline(&mut self.device_filter).desired_width(220.0).hint_text("⌕ Chercher un appareil…"));
                        });
                        if !self.device_message.is_empty(){let color=if self.device_message.starts_with("Erreur"){Color32::from_rgb(255,118,118)}else{CYAN};ui.label(egui::RichText::new(&self.device_message).size(11.0).color(color));}
                        ui.horizontal_wrapped(|ui|{
                            ui.label(egui::RichText::new(format!("☑ {} sélectionné(s)",self.selected_devices.len())).size(11.0).color(MUTED));
                            if ui.button("⏻ Allumer").clicked(){group_action=Some("turn_on");}
                            if ui.button("○ Éteindre").clicked(){group_action=Some("turn_off");}
                            if ui.button("↑ Ouvrir les volets").clicked(){group_action=Some("cover_open");}
                            if ui.button("↓ Fermer les volets").clicked(){group_action=Some("cover_close");}
                            if ui.button("Effacer la sélection").clicked(){self.selected_devices.clear();}
                        });
                        if let Some(action)=group_action{self.bulk_control(action);}
                        ui.add_space(12.0);
                        let mut devices=self.devices.iter().filter(|entity| {
                            let domain=device_domain(entity); let search=self.device_filter.to_lowercase();
                            let id=entity["entity_id"].as_str().unwrap_or("");
                            !domain.is_empty() && (!self.favorites_only||self.favorites.iter().any(|favorite|favorite==id))
                                && (self.area_filter=="Toutes les pièces"||self.device_areas.get(id).is_some_and(|area|area==&self.area_filter))
                                && (search.is_empty() || friendly_name(entity).to_lowercase().contains(&search) || id.to_lowercase().contains(&search))
                        }).cloned().collect::<Vec<_>>();
                        devices.sort_by_key(|entity|!self.favorites.iter().any(|favorite|favorite==entity["entity_id"].as_str().unwrap_or("")));
                        if devices.is_empty() {
                            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(18)).inner_margin(egui::Margin::same(30)).show(ui,|ui|{
                                ui.vertical_centered(|ui|{ui.label(egui::RichText::new("Aucun appareil pilotable trouvé").size(17.0).strong().color(TEXT));ui.add_space(6.0);ui.label(egui::RichText::new("Les lumières, prises, volets et autres entités seront affichés ici.").color(MUTED));});
                            });
                        } else {
                            ui.columns(2,|columns|{
                                for (index,entity) in devices.iter().enumerate() {
                                    let ui=&mut columns[index%2];
                                    let id=entity["entity_id"].as_str().unwrap_or("").to_string();
                                    let domain=device_domain(entity).to_string();
                                    let state=entity["state"].as_str().unwrap_or("unknown").to_string();
                                    let light_modes=entity["attributes"]["supported_color_modes"].as_array().or_else(||entity["attributes"]["color_modes"].as_array());
                                    let supports_brightness=light_modes.is_some_and(|m|m.iter().any(|v|v.as_str().is_some_and(|s|s!="onoff"))) || number(&entity["attributes"]["brightness"]).is_some();
                                    let supports_rgb=light_modes.is_some_and(|m|m.iter().any(|v|v.as_str().is_some_and(|s|matches!(s,"hs"|"rgb"|"rgbw"|"rgbww"|"xy"))));
                                    let active=matches!(state.as_str(),"on"|"open"|"opening"|"unlocked"|"playing"|"heat"|"cool"|"fan_only");
                                    let expanded=self.expanded_device.as_deref()==Some(id.as_str());
                                    let mut selected=self.selected_devices.iter().any(|selected|selected==&id);
                                    let mut selection_changed=false;let mut toggle_favorite=false;
                                    if expanded && self.device_editor_id!=id {
                                        self.device_editor_id=id.clone();
                                        let attrs=&entity["attributes"];
                                        self.device_number_input=match domain.as_str(){
                                            "light"=>number(&attrs["brightness"]).map(|v|(v/255.0*100.0).round()).unwrap_or(100.0),
                                            "cover"=>number(&attrs["current_position"]).unwrap_or(0.0),
                                            "fan"=>number(&attrs["percentage"]).unwrap_or(50.0),
                                            "climate"=>number(&attrs["temperature"]).unwrap_or(20.0),
                                            "media_player"=>number(&attrs["volume_level"]).map(|v|(v*100.0).round()).unwrap_or(30.0),
                                            _=>50.0,
                                        };
                                        if let Some(rgb)=attrs["rgb_color"].as_array(){for i in 0..3{self.device_rgb_input[i]=rgb.get(i).and_then(Value::as_u64).unwrap_or(255).min(255) as u8;}}
                                        let (hue,saturation)=rgb_hsv(self.device_rgb_input);self.device_hue_input=hue as f64;self.device_saturation_input=(saturation*100.0) as f64;
                                    }
                                    let mut commands=Vec::<(String,Value)>::new();
                                    let mut toggle_options=false;
                                    egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(18)).stroke(Stroke::new(1.0_f32,if active{CYAN.gamma_multiply(0.35)}else{BORDER})).show(ui,|ui|{
                                        ui.set_min_width(ui.available_width().max(210.0)); ui.set_min_height(if expanded {250.0}else if self.compact_cards{112.0}else{146.0});
                                        ui.horizontal(|ui|{
                                            if ui.checkbox(&mut selected,"").changed(){selection_changed=true;}
                                            device_icon(ui,&domain,if active {CYAN}else{MUTED});
                                            ui.vertical(|ui|{ui.label(egui::RichText::new(friendly_name(entity)).strong().color(TEXT));ui.label(egui::RichText::new(device_label(&domain)).size(10.0).color(MUTED));});
                                            ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui|{if ui.small_button(if self.favorites.iter().any(|favorite|favorite==&id){"★"}else{"☆"}).on_hover_text("Ajouter aux favoris").clicked(){toggle_favorite=true;}});
                                        });
                                        ui.add_space(10.0);
                                        egui::Frame::new().fill(if active{CYAN.gamma_multiply(0.14)}else{PANEL_ALT}).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(10,7)).show(ui,|ui|{
                                            ui.horizontal_wrapped(|ui|{let (dot,_)=ui.allocate_exact_size(Vec2::splat(10.0),egui::Sense::hover());ui.painter().circle_filled(dot.center(),3.0,if active{CYAN}else{MUTED.gamma_multiply(0.7)});ui.label(egui::RichText::new(human_state(&state)).size(11.0).strong().color(if active{CYAN}else{MUTED}));if let Some(detail)=device_detail(entity,&domain){ui.add_space(6.0);ui.label(egui::RichText::new(detail).size(10.0).color(MUTED));}});
                                        });
                                        ui.add_space(7.0);
                                        ui.horizontal_wrapped(|ui|{
                                            match domain.as_str(){
                                                "light"=>{let (label,service)=if state=="on"{("Éteindre","turn_off")}else{("Allumer","turn_on")};if action_button(ui,label){commands.push((service.into(),json!({})));}},
                                                "switch"|"fan"=>{let label=if active {"Éteindre"}else{"Allumer"};if action_button(ui,label){commands.push(("toggle".into(),json!({})));}},
                                                "cover"=>{let (label,service)=if state=="closed" {("Ouvrir","open_cover")}else if state=="opening"||state=="closing" {("Arrêter","stop_cover")}else{("Fermer","close_cover")};if action_button(ui,label){commands.push((service.into(),json!({})));}},
                                                "climate"=>{let (label,service)=if state=="off" {("Activer","turn_on")}else{("Arrêter","turn_off")};if action_button(ui,label){commands.push((service.into(),json!({})));}},
                                                "lock"=>{let (label,service)=if state=="locked" {("Déverrouiller","unlock")}else{("Verrouiller","lock")};if action_button(ui,label){commands.push((service.into(),json!({})));}},
                                                "media_player"=>if action_button(ui,"Lecture / pause"){commands.push(("media_play_pause".into(),json!({})));},
                                                "vacuum"=>{let label=if state=="cleaning" {"Pause"}else{"Démarrer"};if action_button(ui,label){commands.push((if state=="cleaning"{"pause"}else{"start"}.into(),json!({})));}},
                                                _=>(),
                                            }
                                            if matches!(domain.as_str(),"light"|"switch"|"cover"|"fan"|"climate"|"media_player"|"vacuum") && ui.button(if expanded{"− Options"}else{"+ Options"}).clicked(){toggle_options=true;}
                                        });
                                        if domain=="light" && supports_brightness {
                                            ui.add_space(5.0);
                                            ui.horizontal_wrapped(|ui|{
                                                ui.label(egui::RichText::new("Luminosité").size(10.0).color(MUTED));
                                                for pct in [25,50,75,100] { if ui.small_button(format!("{pct} %")).clicked(){commands.push(("turn_on".into(),json!({"brightness_pct":pct})));} }
                                            });
                                            if supports_rgb {
                                                ui.add_space(3.0);
                                                ui.horizontal_wrapped(|ui|{
                                                    ui.label(egui::RichText::new("Couleur").size(10.0).color(MUTED));
                                                    for (label,rgb) in [("Rouge",[245,75,90]),("Orange",[255,151,66]),("Jaune",[255,210,76]),("Vert",[63,207,148]),("Bleu",[74,151,255]),("Violet",[169,112,255]),("Blanc",[235,242,255])] {
                                                        let swatch=Color32::from_rgb(rgb[0],rgb[1],rgb[2]);
                                                        let response=ui.add(egui::Button::new(egui::RichText::new("●").size(17.0).color(swatch)).fill(PANEL_ALT).corner_radius(CornerRadius::same(7)));
                                                        if response.on_hover_text(label).clicked(){commands.push(("turn_on".into(),json!({"rgb_color":rgb})));}
                                                    }
                                                });
                                            }
                                        }
                                        if expanded {
                                            ui.add_space(10.0);
                                            let (rule,_)=ui.allocate_exact_size(Vec2::new(ui.available_width(),1.0),egui::Sense::hover());ui.painter().rect_filled(rule,0.0,BORDER);
                                            ui.add_space(8.0);
                                            match domain.as_str(){
                                                "switch"=>{ui.horizontal_wrapped(|ui|{ui.label(egui::RichText::new("⏱ Éteindre dans").size(10.0).color(MUTED));ui.add(egui::DragValue::new(&mut self.timer_minutes).range(1.0..=1440.0).speed(1.0).suffix(" min"));if ui.button("Programmer").clicked(){self.schedule_off(&id,friendly_name(entity),self.timer_minutes);}});},
                                                "light"=>{
                                                    ui.horizontal_wrapped(|ui|{ui.label(egui::RichText::new("⏱ Éteindre dans").size(10.0).color(MUTED));ui.add(egui::DragValue::new(&mut self.timer_minutes).range(1.0..=1440.0).speed(1.0).suffix(" min"));if ui.button("Programmer").clicked(){self.schedule_off(&id,friendly_name(entity),self.timer_minutes);}});
                                                    let modes=entity["attributes"]["supported_color_modes"].as_array().or_else(||entity["attributes"]["color_modes"].as_array());
                                                    if modes.is_some_and(|m|m.iter().any(|v|v.as_str().is_some_and(|s|s.contains("color_temp")))){
                                                        ui.label(egui::RichText::new("Teinte blanche").size(10.0).color(MUTED));
                                                        ui.horizontal_wrapped(|ui|for (label,kelvin) in [("Chaud",2700),("Neutre",4000),("Froid",5500)]{if ui.small_button(label).clicked(){commands.push(("turn_on".into(),json!({"color_temp_kelvin":kelvin})));}});
                                                    }
                                                },
                                                "cover"=>{ui.label(egui::RichText::new("Position du volet").size(10.0).color(MUTED));ui.horizontal_wrapped(|ui|{if ui.small_button("Stop").clicked(){commands.push(("stop_cover".into(),json!({})));}for pos in [0,25,50,75,100]{if ui.small_button(format!("{pos} %")).clicked(){commands.push(("set_cover_position".into(),json!({"position":pos})));}}});},
                                                "fan"=>{ui.label(egui::RichText::new("Vitesse").size(10.0).color(MUTED));ui.horizontal_wrapped(|ui|for pct in [25,50,75,100]{if ui.small_button(format!("{pct} %")).clicked(){commands.push(("set_percentage".into(),json!({"percentage":pct})));}});},
                                                "climate"=>{let current=number(&entity["attributes"]["temperature"]).unwrap_or(20.0);let measured=number(&entity["attributes"]["current_temperature"]);ui.label(egui::RichText::new(format!("Consigne · {current:.1} °C{}",measured.map(|v|format!("   ·   Ambiante {v:.1} °C")).unwrap_or_default())).size(10.0).color(MUTED));ui.horizontal_wrapped(|ui|for (label,delta) in [("−1°",-1.0),("−0,5°",-0.5),("+0,5°",0.5),("+1°",1.0)]{if ui.small_button(label).clicked(){commands.push(("set_temperature".into(),json!({"temperature":(current+delta).clamp(5.0,35.0)})));}});if let Some(modes)=entity["attributes"]["hvac_modes"].as_array(){ui.horizontal_wrapped(|ui|for mode in modes.iter().filter_map(Value::as_str){if ui.small_button(mode).clicked(){commands.push(("set_hvac_mode".into(),json!({"hvac_mode":mode})));}});}if let Some(presets)=entity["attributes"]["preset_modes"].as_array(){ui.horizontal_wrapped(|ui|for preset in presets.iter().filter_map(Value::as_str){if ui.small_button(preset).clicked(){commands.push(("set_preset_mode".into(),json!({"preset_mode":preset})));}});}},
                                                "media_player"=>{ui.horizontal_wrapped(|ui|{
                                                    if ui.small_button("Volume −").clicked(){commands.push(("volume_down".into(),json!({})));}
                                                    if ui.small_button("Volume +").clicked(){commands.push(("volume_up".into(),json!({})));}
                                                    for (label,level) in [("20 %",0.2),("40 %",0.4),("60 %",0.6),("80 %",0.8)]{if ui.small_button(label).clicked(){commands.push(("volume_set".into(),json!({"volume_level":level})));}}
                                                    let muted=entity["attributes"]["is_volume_muted"].as_bool().unwrap_or(false);
                                                    if ui.small_button(if muted{"Réactiver le son"}else{"Muet"}).clicked(){commands.push(("volume_mute".into(),json!({"is_volume_muted":!muted})));}
                                                    if ui.small_button("Arrêter").clicked(){commands.push(("media_stop".into(),json!({})));}
                                                });},
                                                "vacuum"=>{ui.horizontal_wrapped(|ui|{
                                                    for (label,service) in [("Pause","pause"),("Arrêter","stop"),("Retour à la base","return_to_base"),("Localiser","locate")] {
                                                        if ui.small_button(label).clicked(){commands.push((service.into(),json!({})));}
                                                    }
                                                });},
                                                _=>(),
                                            }
                                            if matches!(domain.as_str(),"light"|"cover"|"fan"|"climate"|"media_player") {
                                                ui.add_space(8.0);
                                                ui.label(egui::RichText::new("RÉGLAGE PRÉCIS").size(9.0).strong().color(MUTED));
                                                match domain.as_str(){
                                                    "light"=>{
                                                        if supports_brightness {ui.horizontal_wrapped(|ui|{ui.label("Luminosité");ui.add(egui::DragValue::new(&mut self.device_number_input).range(1.0..=100.0).speed(1.0).suffix(" %"));if ui.button("Appliquer").clicked(){commands.push(("turn_on".into(),json!({"brightness_pct":self.device_number_input.round()})));}});}
                                                        if supports_rgb {ui.horizontal(|ui|{
                                                            let wheel_committed=paint_color_wheel(ui,&mut self.device_rgb_input);
                                                            let (hue,saturation)=rgb_hsv(self.device_rgb_input);self.device_hue_input=hue as f64;self.device_saturation_input=(saturation*100.0) as f64;
                                                            if wheel_committed {commands.push(("turn_on".into(),json!({"rgb_color":self.device_rgb_input})));}
                                                            ui.add_space(8.0);
                                                            ui.vertical(|ui|{
                                                                ui.label(egui::RichText::new("COULEUR").size(9.0).strong().color(MUTED));
                                                                let mut hs_changed=false;
                                                                ui.horizontal(|ui|{ui.label("Teinte");hs_changed|=ui.add(egui::DragValue::new(&mut self.device_hue_input).range(0.0..=359.0).speed(1.0).suffix("°")).changed();});
                                                                ui.horizontal(|ui|{ui.label("Saturation");hs_changed|=ui.add(egui::DragValue::new(&mut self.device_saturation_input).range(0.0..=100.0).speed(1.0).suffix(" %")).changed();});
                                                                if hs_changed {self.device_rgb_input=hsv_rgb(self.device_hue_input as f32,(self.device_saturation_input/100.0) as f32);}
                                                                let mut rgb_changed=false;
                                                                ui.horizontal(|ui|{ui.label("R");rgb_changed|=ui.add(egui::DragValue::new(&mut self.device_rgb_input[0]).range(0..=255).speed(1)).changed();});
                                                                ui.horizontal(|ui|{ui.label("V");rgb_changed|=ui.add(egui::DragValue::new(&mut self.device_rgb_input[1]).range(0..=255).speed(1)).changed();});
                                                                ui.horizontal(|ui|{ui.label("B");rgb_changed|=ui.add(egui::DragValue::new(&mut self.device_rgb_input[2]).range(0..=255).speed(1)).changed();});
                                                                if rgb_changed {let (hue,saturation)=rgb_hsv(self.device_rgb_input);self.device_hue_input=hue as f64;self.device_saturation_input=(saturation*100.0) as f64;}
                                                                if ui.button("Appliquer RVB").clicked(){commands.push(("turn_on".into(),json!({"rgb_color":self.device_rgb_input})));}
                                                            });
                                                        });}
                                                    },
                                                    "cover"=>{ui.horizontal_wrapped(|ui|{ui.label("Position");ui.add(egui::DragValue::new(&mut self.device_number_input).range(0.0..=100.0).speed(1.0).suffix(" %"));if ui.button("Appliquer").clicked(){commands.push(("set_cover_position".into(),json!({"position":self.device_number_input.round()})));}});},
                                                    "fan"=>{ui.horizontal_wrapped(|ui|{ui.label("Vitesse");ui.add(egui::DragValue::new(&mut self.device_number_input).range(0.0..=100.0).speed(1.0).suffix(" %"));if ui.button("Appliquer").clicked(){commands.push(("set_percentage".into(),json!({"percentage":self.device_number_input.round()})));}});},
                                                    "climate"=>{ui.horizontal_wrapped(|ui|{ui.label("Consigne");ui.add(egui::DragValue::new(&mut self.device_number_input).range(5.0..=35.0).speed(0.1).fixed_decimals(1).suffix(" °C"));if ui.button("Appliquer").clicked(){commands.push(("set_temperature".into(),json!({"temperature":self.device_number_input})));}});},
                                                    "media_player"=>{ui.horizontal_wrapped(|ui|{ui.label("Volume");ui.add(egui::DragValue::new(&mut self.device_number_input).range(0.0..=100.0).speed(1.0).suffix(" %"));if ui.button("Appliquer").clicked(){commands.push(("volume_set".into(),json!({"volume_level":self.device_number_input/100.0})));}});},
                                                    _=>(),
                                                }
                                            }
                                        }
                                    });
                                    if toggle_options {self.expanded_device=if expanded{None}else{Some(id.clone())};}
                                    if selection_changed {if selected{if !self.selected_devices.contains(&id){self.selected_devices.push(id.clone());}}else{self.selected_devices.retain(|selected|selected!=&id);}}
                                    if toggle_favorite {if self.favorites.iter().any(|favorite|favorite==&id){self.favorites.retain(|favorite|favorite!=&id);}else{self.favorites.push(id.clone());}let _=save_settings(self);}
                                    for (service,extra) in commands {self.control_device(&id,&domain,&service,extra);}
                                    ui.add_space(12.0);
                                }
                            });
                        }
                    }
                    Tab::Settings => {
                        egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(20)).stroke(Stroke::new(1.0_f32,BORDER)).show(ui,|ui|{
                            ui.label(egui::RichText::new("Serveurs Home Assistant").size(18.0).strong().color(TEXT));
                            ui.label(egui::RichText::new("Enregistre plusieurs adresses pour accéder au même serveur depuis différents réseaux.").size(11.0).color(MUTED));
                            ui.add_space(12.0);
                            ui.horizontal(|ui|{ui.label(egui::RichText::new("NOM").size(10.0).strong().color(MUTED));ui.add(egui::TextEdit::singleline(&mut self.server_name_input).desired_width(220.0).hint_text("Maison"));});
                            ui.horizontal(|ui|{ui.label(egui::RichText::new("ADRESSE").size(10.0).strong().color(MUTED));ui.add(egui::TextEdit::singleline(&mut self.url).desired_width(360.0).hint_text("http://homeassistant.local:8123"));});
                            ui.horizontal(|ui|{ui.label(egui::RichText::new("JETON").size(10.0).strong().color(MUTED));ui.add(egui::TextEdit::singleline(&mut self.token).password(true).desired_width(360.0).hint_text("Jeton d’accès longue durée"));});
                            ui.add_space(8.0);
                            ui.horizontal(|ui|{
                                if action_button(ui,"Enregistrer ce serveur") {self.message=match self.save_current_server(){Ok(())=>"Serveur enregistré sur cet appareil.".into(),Err(e)=>format!("Erreur d’enregistrement : {e}")};}
                                if action_button(ui,"Enregistrer et connecter") {self.connect();}
                            });
                            ui.add_space(16.0);
                            ui.label(egui::RichText::new("SERVEURS ENREGISTRÉS").size(10.0).strong().color(MUTED));
                            let saved=self.servers.clone();
                            let mut remove_index=None;let mut selected_index=None;
                            for (index,server) in saved.iter().enumerate(){
                                ui.horizontal(|ui|{
                                    let active=server.url.trim_end_matches('/')==self.url.trim().trim_end_matches('/');
                                    if ui.selectable_label(active,egui::RichText::new(format!("{}   ·   {}",server.name,server.url)).color(TEXT)).clicked(){selected_index=Some(index);}
                                    if ui.small_button("Supprimer").clicked(){remove_index=Some(index);}
                                });
                            }
                            if let Some(index)=selected_index {self.select_server(index);}
                            if let Some(index)=remove_index {
                                if let Some(server)=self.servers.get(index){if let Ok(entry)=keyring::Entry::new(KEYRING_SERVICE,&token_account(&server.url)){let _=entry.delete_credential();}}
                                self.servers.remove(index);
                                self.message=match save_settings(self){Ok(())=>"Serveur supprimé de la liste.".into(),Err(e)=>format!("Erreur d’enregistrement : {e}")};
                            }
                        });
                        ui.add_space(14.0);
                        ui.columns(2,|columns|{
                            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(18)).stroke(Stroke::new(1.0_f32,BORDER)).show(&mut columns[0],|ui|{
                                ui.label(egui::RichText::new("◇ Scènes rapides").size(17.0).strong().color(TEXT));
                                ui.label(egui::RichText::new("Sélectionne des appareils dans Appareils pour mémoriser leur état actuel.").size(10.0).color(MUTED));
                                ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.scene_name_input).desired_width(170.0).hint_text("Nom de la scène"));if ui.button(format!("Créer ({})",self.selected_devices.len())).clicked(){let selected=self.selected_devices.clone();let name=self.scene_name_input.clone();self.create_scene(&name,&selected);}});
                                let saved_scenes=self.scenes.clone();let mut remove_scene=None;
                                for (index,scene) in saved_scenes.iter().enumerate(){ui.horizontal_wrapped(|ui|{ui.label(egui::RichText::new(format!("◈ {} · {} appareils",scene.name,scene.entity_ids.len())).color(TEXT));if ui.small_button("Lancer").clicked(){self.control_device(&format!("scene.{}",scene.scene_id),"scene","turn_on",json!({}));}if ui.small_button("×").clicked(){remove_scene=Some(index);}});}
                                if let Some(index)=remove_scene{self.scenes.remove(index);let _=save_settings(self);}
                                ui.add_space(8.0);ui.label(egui::RichText::new("⏱ Minuteurs actifs").strong().color(TEXT));
                                let timers=self.timers.clone();let mut remove_timer=None;
                                for (index,timer) in timers.iter().enumerate(){let remaining=(timer.due_at-Local::now().timestamp()).max(0);ui.horizontal(|ui|{ui.label(egui::RichText::new(format!("{} · dans {} min",timer.name,(remaining+59)/60)).size(11.0).color(MUTED));if ui.small_button("Annuler").clicked(){remove_timer=Some(index);}});}
                                if let Some(index)=remove_timer{self.timers.remove(index);let _=save_settings(self);}
                            });
                            egui::Frame::new().fill(PANEL).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(18)).stroke(Stroke::new(1.0_f32,BORDER)).show(&mut columns[1],|ui|{
                                ui.label(egui::RichText::new("⚙ Affichage & alertes").size(17.0).strong().color(TEXT));
                                ui.checkbox(&mut self.compact_cards,"Cartes d’appareils compactes");
                                ui.horizontal(|ui|{ui.label("Alerte énergie aujourd’hui");ui.add(egui::DragValue::new(&mut self.energy_alert_kwh).range(1.0..=200.0).speed(1.0).fixed_decimals(0).suffix(" kWh"));});
                                ui.label(egui::RichText::new("Une alerte apparaît dans Résumé quand la consommation dépasse ce seuil.").size(10.0).color(MUTED));
                                ui.add_space(12.0);ui.label(egui::RichText::new("◷ Actions récentes").strong().color(TEXT));
                                if self.action_history.is_empty(){ui.label(egui::RichText::new("Aucune action enregistrée pour l’instant.").size(11.0).color(MUTED));}
                                for entry in self.action_history.iter().take(12){ui.label(egui::RichText::new(format!("• {entry}")).size(10.0).color(MUTED));}
                                if ui.button("Enregistrer ces réglages").clicked(){self.message=match save_settings(self){Ok(())=>"Réglages enregistrés.".into(),Err(error)=>format!("Enregistrement impossible : {error}")};}
                            });
                        });
                    }
                }
            });
        });
    }
}

fn energy_marker(ui:&mut egui::Ui,label:&str,color:Color32){
    let (rect,_)=ui.allocate_exact_size(Vec2::splat(24.0),egui::Sense::hover());
    let painter=ui.painter_at(rect);
    painter.rect_filled(rect,CornerRadius::same(7),color.gamma_multiply(0.12));
    let icon=if label.to_lowercase().contains("solaire"){1}else if label.to_lowercase().contains("batterie"){3}else{0};
    flow_icon(&painter,rect.center(),icon,color);
}

fn energy_row(ui:&mut egui::Ui,label:&str,value:f64,color:Color32,total:f64) {
    ui.horizontal(|ui| {
        energy_marker(ui,label,color);
        ui.label(egui::RichText::new(label).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {ui.label(egui::RichText::new(fmt_kwh(value)).strong().color(TEXT));});
    });
    let width=ui.available_width(); let fraction=(value.abs()/total.max(0.01)).clamp(0.0,1.0) as f32;
    let (rect,_)=ui.allocate_exact_size(Vec2::new(width,5.0),egui::Sense::hover());
    ui.painter().rect_filled(rect,CornerRadius::same(3),PANEL_ALT);
    ui.painter().rect_filled(Rect::from_min_size(rect.min,Vec2::new(rect.width()*fraction,rect.height())),CornerRadius::same(3),color);
    ui.add_space(8.0);
}

fn source_row(ui:&mut egui::Ui,name:&str,kind:&str,value:f64,color:Color32,cost:String) {
    ui.horizontal(|ui| {
        energy_marker(ui,kind,color);
        ui.vertical(|ui| {ui.label(egui::RichText::new(name).strong().color(TEXT));ui.label(egui::RichText::new(kind).size(10.0).color(MUTED));});
        ui.with_layout(egui::Layout::right_to_left(Align::Center),|ui| {ui.label(egui::RichText::new(cost).color(MUTED));ui.add_space(18.0);ui.label(egui::RichText::new(fmt_kwh(value)).strong().color(TEXT));});
    });
    ui.add_space(8.0);ui.separator();ui.add_space(8.0);
}

fn legend(ui:&mut egui::Ui,label:&str,color:Color32) {
    ui.horizontal(|ui| {ui.label(egui::RichText::new("●").color(color));ui.label(egui::RichText::new(label).size(11.0).color(MUTED));});
}

fn live_power(data:&EnergyData,kind:&str)->String {
    if let Some(value)=live_rate_watts(data,kind) {return format!("{value:.0} W");}
    if kind=="home" {
        let readings=["solar","grid","battery"].into_iter().filter_map(|source|live_rate_watts(data,source)).collect::<Vec<_>>();
        if !readings.is_empty() {return format!("~{:.0} W",readings.iter().sum::<f64>());}
    }
    "— W".into()
}

fn live_rate_watts(data:&EnergyData,kind:&str)->Option<f64> {
    let source=data.preferences["energy_sources"].as_array()?.iter().find(|source|source["type"]==kind)?;
    let id=source["stat_rate"].as_str()?;
    let entity=data.live.get(id)?;
    let value=number(&entity["state"])?;
    let unit=entity["attributes"]["unit_of_measurement"].as_str().unwrap_or("W").trim();
    Some(match unit.to_lowercase().as_str(){"kw"=>value*1000.0,"mw"=>value*1_000_000.0,"w"=>value,_=>value})
}

fn live_battery(data:&EnergyData)->String {
    let Some(source)=data.preferences["energy_sources"].as_array().into_iter().flatten().find(|source|source["type"]=="battery") else{return "— %".into()};
    let Some(id)=source["stat_soc"].as_str() else{return "— %".into()};
    data.live.get(id).and_then(|v|number(&v["state"])).map(|value|format!("{value:.0} %")).unwrap_or_else(||"— %".into())
}

fn main()->eframe::Result<()> {
    let image=image::load_from_memory(include_bytes!("../assets/maisonflux-icon.png")).expect("MaisonFlux icon is valid")
        .resize_exact(256,256,image::imageops::FilterType::Lanczos3).to_rgba8();
    let icon=Arc::new(egui::IconData{rgba:image.into_raw(),width:256,height:256});
    let viewport=egui::ViewportBuilder::default().with_title("MaisonFlux").with_inner_size([1220.0,680.0]).with_min_inner_size([900.0,600.0]).with_icon(icon);
    eframe::run_native("MaisonFlux",eframe::NativeOptions{viewport,..Default::default()},Box::new(|_cc|Ok(Box::<HomeApp>::default())))
}

