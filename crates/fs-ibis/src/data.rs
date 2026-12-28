//! The typed content of the blocks. A number that the file gives as `NA` or not at all is NaN.

use crate::Note;
use crate::keyword::Class;

/// The three columns typ, min, max; NaN = `NA`.
pub type Tri = [f64; 3];

/// A column of the file. `Min` is the slow / weak condition and `Max` the fast / strong one, not
/// the smallest and largest value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    Typ,
    Min,
    Max,
}

impl Corner {
    pub const ALL: [Corner; 3] = [Corner::Typ, Corner::Min, Corner::Max];

    pub fn name(self) -> &'static str {
        ["typ", "min", "max"][self as usize]
    }
    /// The value of this corner, or of typ when the column says `NA`.
    pub fn of(self, v: &Tri) -> f64 {
        let x = v[self as usize];
        if x.is_nan() { v[0] } else { x }
    }
}

/// `Model_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelType {
    Input,
    Output,
    Io,
    ThreeState,
    /// `Open_drain` and `Open_sink`: only the pull-down switches.
    OpenSink,
    IoOpenSink,
    OpenSource,
    IoOpenSource,
    InputEcl,
    OutputEcl,
    IoEcl,
    ThreeStateEcl,
    Terminator,
    Series,
    SeriesSwitch,
    /// The four `*_diff` types, which exist only with `[External Model]`.
    TrueDiff,
}

impl ModelType {
    pub(crate) fn parse(s: &str) -> Option<ModelType> {
        use ModelType::*;
        Some(match s.to_ascii_lowercase().replace('-', "_").as_str() {
            "input" => Input,
            "output" => Output,
            "i/o" => Io,
            "3_state" => ThreeState,
            "open_drain" | "open_sink" => OpenSink,
            "i/o_open_drain" | "i/o_open_sink" => IoOpenSink,
            "open_source" => OpenSource,
            "i/o_open_source" => IoOpenSource,
            "input_ecl" => InputEcl,
            "output_ecl" => OutputEcl,
            "i/o_ecl" => IoEcl,
            "3_state_ecl" => ThreeStateEcl,
            "terminator" => Terminator,
            "series" => Series,
            "series_switch" => SeriesSwitch,
            "input_diff" | "output_diff" | "i/o_diff" | "3_state_diff" => TrueDiff,
            _ => return None,
        })
    }
    /// Name as in the format.
    pub fn name(self) -> &'static str {
        use ModelType::*;
        match self {
            Input => "Input",
            Output => "Output",
            Io => "I/O",
            ThreeState => "3-state",
            OpenSink => "Open_sink",
            IoOpenSink => "I/O_open_sink",
            OpenSource => "Open_source",
            IoOpenSource => "I/O_open_source",
            InputEcl => "Input_ECL",
            OutputEcl => "Output_ECL",
            IoEcl => "I/O_ECL",
            ThreeStateEcl => "3-state_ECL",
            Terminator => "Terminator",
            Series => "Series",
            SeriesSwitch => "Series_switch",
            TrueDiff => "true differential",
        }
    }
    /// ECL types: the pull-down table is relative to the pull-up supply too.
    pub fn ecl(self) -> bool {
        use ModelType::*;
        matches!(self, InputEcl | OutputEcl | IoEcl | ThreeStateEcl)
    }
    pub fn drives(self) -> bool {
        use ModelType::*;
        !matches!(
            self,
            Input | InputEcl | Terminator | Series | SeriesSwitch | TrueDiff
        )
    }
    /// The driver can be switched off by the enable input.
    pub fn can_disable(self) -> bool {
        use ModelType::*;
        matches!(
            self,
            Io | ThreeState | IoOpenSink | IoOpenSource | IoEcl | ThreeStateEcl
        )
    }
    pub fn receives(self) -> bool {
        use ModelType::*;
        matches!(
            self,
            Input | Io | IoOpenSink | IoOpenSource | InputEcl | IoEcl
        )
    }
    /// Element between two pins.
    pub fn series(self) -> bool {
        matches!(self, ModelType::Series | ModelType::SeriesSwitch)
    }
}

/// A table with columns typ, min, max over a strictly monotone axis (voltage or time), in the
/// order of the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub line: usize,
    pub x: Vec<f64>,
    /// One vector per corner; NaN = `NA`.
    pub y: [Vec<f64>; 3],
}

impl Table {
    /// Every value of the column is `NA`.
    pub fn missing(&self, c: Corner) -> bool {
        self.y[c as usize].iter().all(|y| y.is_nan())
    }
    /// The points of a corner by rising axis, rows with `NA` left out; the typ column when the
    /// whole column is `NA`.
    pub fn column(&self, c: Corner) -> (Vec<f64>, Vec<f64>) {
        let y = &self.y[if self.missing(c) { 0 } else { c as usize }];
        let p = self.x.iter().zip(y).filter(|(_, y)| !y.is_nan());
        let (mut x, mut y): (Vec<f64>, Vec<f64>) = p.map(|(a, b)| (*a, *b)).unzip();
        if x.first() > x.last() {
            x.reverse();
            y.reverse();
        }
        (x, y)
    }
}

/// `[Rising Waveform]` or `[Falling Waveform]` with its fixture and `[Composite Current]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Waveform {
    pub line: usize,
    pub rising: bool,
    pub r_fixture: f64,
    /// By corner; min and max are NaN when the file gives no `V_fixture_min` / `_max`.
    pub v_fixture: Tri,
    pub c_fixture: f64,
    pub l_fixture: f64,
    pub r_dut: f64,
    pub l_dut: f64,
    pub c_dut: f64,
    pub table: Table,
    /// Current into the pull-up supply terminal over the same time axis.
    pub composite: Option<Table>,
}

/// `[Ramp]`: 20 % to 80 % of the swing as (dV, dt) by corner.
#[derive(Clone, Debug, PartialEq)]
pub struct Ramp {
    pub line: usize,
    pub r_load: f64,
    pub rise: [(f64, f64); 3],
    pub fall: [(f64, f64); 3],
}

/// A line of `[Model Spec]`.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecRow {
    /// Lower case.
    pub name: String,
    pub line: usize,
    pub value: Tri,
}

/// One of the supplies of a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supply {
    Pullup,
    Pulldown,
    PowerClamp,
    GndClamp,
    External,
}

/// `[Receiver Thresholds]`; NaN = not given. The `vin*` values are offsets from `vth`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverThresholds {
    pub line: usize,
    pub vth: f64,
    pub vth_min: f64,
    pub vth_max: f64,
    pub vinh_ac: f64,
    pub vinh_dc: f64,
    pub vinl_ac: f64,
    pub vinl_dc: f64,
    pub threshold_sensitivity: f64,
    pub reference_supply: Option<Supply>,
    pub vcross_low: f64,
    pub vcross_high: f64,
    pub vdiff_ac: f64,
    pub vdiff_dc: f64,
    pub tslew_ac: f64,
    pub tdiffslew_ac: f64,
}

/// When a submodel is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmodelMode {
    Driving,
    NonDriving,
    All,
}

impl SubmodelMode {
    /// Whether the submodel acts while the driver is on (or off).
    pub fn active(self, driving: bool) -> bool {
        match self {
            SubmodelMode::All => true,
            SubmodelMode::Driving => driving,
            SubmodelMode::NonDriving => !driving,
        }
    }
}

/// A line of `[Add Submodel]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddSubmodel {
    pub name: String,
    pub mode: SubmodelMode,
    pub line: usize,
}

/// `Submodel_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmodelType {
    DynamicClamp,
    BusHold,
    FallBack,
}

/// A keyword inside a block that this crate does not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// In normal form, or `Sub_parameter` text for an unknown setting.
    pub what: String,
    pub line: usize,
    pub class: Class,
}

/// `[Model]` or `[Submodel]`.
#[derive(Clone, Debug)]
pub struct Model {
    pub name: String,
    pub line: usize,
    /// `None`: missing or unknown (an error note says so); always `None` in a submodel.
    pub model_type: Option<ModelType>,
    pub submodel_type: Option<SubmodelType>,
    pub inverting: bool,
    pub enable_active_low: bool,
    pub vinl: f64,
    pub vinh: f64,
    pub vmeas: f64,
    pub vref: f64,
    pub cref: f64,
    pub rref: f64,
    /// `C_comp`, `C_comp_pullup`, `_pulldown`, `_power_clamp`, `_gnd_clamp`: min and max are
    /// smallest and largest value.
    pub c_comp: [Option<Tri>; 5],
    /// The same from `[C Comp Corner]`: min and max belong to the corners.
    pub c_comp_corner: [Option<Tri>; 5],
    pub temperature: Option<Tri>,
    pub voltage_range: Option<Tri>,
    pub pullup_reference: Option<Tri>,
    pub pulldown_reference: Option<Tri>,
    pub power_clamp_reference: Option<Tri>,
    pub gnd_clamp_reference: Option<Tri>,
    pub external_reference: Option<Tri>,
    pub rgnd: Option<Tri>,
    pub rpower: Option<Tri>,
    pub rac: Option<Tri>,
    pub cac: Option<Tri>,
    pub ttgnd: Option<Tri>,
    pub ttpower: Option<Tri>,
    /// Voltage axes as in the file: supply minus pad for pull-up, power clamp and ISSO PU.
    pub pullup: Option<Table>,
    pub pulldown: Option<Table>,
    pub power_clamp: Option<Table>,
    pub gnd_clamp: Option<Table>,
    pub isso_pu: Option<Table>,
    pub isso_pd: Option<Table>,
    pub ramp: Option<Ramp>,
    pub waveforms: Vec<Waveform>,
    pub spec: Vec<SpecRow>,
    pub thresholds: Option<ReceiverThresholds>,
    pub submodels: Vec<AddSubmodel>,
    /// `[Initial Delay]`: V-T and I-T.
    pub initial_delay: [Option<Tri>; 2],
    /// `[Submodel Spec]`: V_trigger_r, V_trigger_f, Off_delay.
    pub trigger: [Option<Tri>; 3],
    pub power_pulse: Option<Table>,
    pub gnd_pulse: Option<Table>,
    pub unsupported: Vec<Unsupported>,
    pub notes: Vec<Note>,
}

impl Model {
    /// A line of `[Model Spec]` by its lower-case name.
    pub fn spec(&self, name: &str) -> Option<&Tri> {
        self.spec.iter().find(|r| r.name == name).map(|r| &r.value)
    }
}

/// `[Model Selector]`: names and descriptions in file order.
#[derive(Clone, Debug)]
pub struct Selector {
    pub name: String,
    pub line: usize,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub model: String,
    pub description: String,
    pub line: usize,
}

/// What the third column of `[Pin]` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    /// A model or a model selector.
    Signal,
    Power,
    Gnd,
    Nc,
    CircuitCall,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub name: String,
    pub signal: String,
    pub model: String,
    pub kind: PinKind,
    /// NaN: `NA` or no column (the values of `[Package]` count).
    pub r: f64,
    pub l: f64,
    pub c: f64,
    pub line: usize,
}

/// `[Diff Pin]`, defaults filled in (vdiff 200 mV, delays 0, max delay = typ).
#[derive(Clone, Debug, PartialEq)]
pub struct DiffPin {
    pub pin: String,
    pub inv_pin: String,
    pub vdiff: f64,
    pub tdelay: Tri,
    pub line: usize,
}

/// `[Pin Mapping]`: bus labels, `None` = `NC`. With three columns the clamps use the buses of the
/// pull-down and the pull-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinMap {
    pub pin: String,
    pub pulldown: Option<String>,
    pub pullup: Option<String>,
    pub gnd_clamp: Option<String>,
    pub power_clamp: Option<String>,
    pub external: Option<String>,
    pub line: usize,
}

/// A line of `[Series Pin Mapping]`: an element between two pins (not supported yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesPin {
    pub pin: String,
    pub pin2: String,
    pub model: String,
    pub line: usize,
}

/// `[Component]`.
#[derive(Clone, Debug)]
pub struct Component {
    pub name: String,
    pub line: usize,
    pub manufacturer: String,
    /// `R_pkg`, `L_pkg`, `C_pkg`; `None` = missing.
    pub package: [Option<Tri>; 3],
    /// Name in `[Package Model]` and its line.
    pub package_model: Option<(String, usize)>,
    pub pins: Vec<Pin>,
    pub diff: Vec<DiffPin>,
    pub mapping: Vec<PinMap>,
    pub series: Vec<SeriesPin>,
    pub unsupported: Vec<Unsupported>,
    pub notes: Vec<Note>,
}

impl Component {
    pub fn pin(&self, name: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.name == name)
    }
}

/// A symmetric matrix of a package model: the entries `(row, column, value)` with
/// `row <= column` in the order of `[Pin Numbers]`, sorted, entries not listed are 0.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Matrix {
    pub line: usize,
    pub entries: Vec<(usize, usize, f64)>,
}

impl Matrix {
    pub fn get(&self, i: usize, j: usize) -> f64 {
        let k = if i < j { (i, j) } else { (j, i) };
        match self.entries.binary_search_by_key(&k, |e| (e.0, e.1)) {
            Ok(n) => self.entries[n].2,
            Err(_) => 0.0,
        }
    }
}

/// `[Define Package Model]` with matrices.
#[derive(Clone, Debug)]
pub struct PackageModel {
    pub name: String,
    pub line: usize,
    pub description: String,
    pub pins: Vec<String>,
    /// `[Merged Pins]`: the pin that holds the data and the pins merged into it.
    pub merged: Vec<(String, Vec<String>)>,
    /// `None`: no `[Resistance Matrix]` (all zero).
    pub r: Option<Matrix>,
    pub l: Option<Matrix>,
    pub c: Option<Matrix>,
    pub unsupported: Vec<Unsupported>,
    pub notes: Vec<Note>,
}
