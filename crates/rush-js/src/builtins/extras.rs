//! Instala os embutidos escritos em JavaScript (`extras.js`) e as nativas
//! de que eles precisam.

use super::{arg, NResult};
use crate::heap::ObjKind;
use crate::value::{Key, Value};
use crate::vm::{JsError, Runtime};

const SOURCE: &str = include_str!("extras.js");
/// Nomes (inglês e português), subtags prováveis e preferências por região,
/// do CLDR. Uma linha por registro; a primeira letra diz o tipo.
const DATA: &str = include_str!("dados.txt");

fn is_error(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(crate::embed::is_error(rt, arg(args, 0))))
}

/// `brand(objeto, tag)`: marca um `Intl.Locale` para que os outros
/// construtores do `Intl` o reconheçam como localidade.
fn brand(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if let (Value::Object(o), Some(slot)) = (arg(args, 0), rt.realm.intl_slot) {
        rt.define_data(o, Key::Sym(slot), arg(args, 1), 0);
    }
    Ok(Value::Undefined)
}

fn data(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    // O Git no Windows pode ter posto CRLF no arquivo.
    Ok(rt.str_value(&DATA.replace('\r', "")))
}

/// Fusos que o sistema conhece (`undefined` sem porta de fusos).
fn zone_names(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    let Some(names) = crate::intl_host::host().and_then(|h| h.zone_names()) else {
        return Ok(Value::Undefined);
    };
    let names: Vec<Value> = names.iter().map(|n| rt.str_value(n)).collect();
    Ok(rt.new_array(&names))
}

/// A tag de um `Intl.Locale`, se `v` for um.
pub(super) fn locale_tag(rt: &Runtime, v: Value) -> Option<String> {
    let (Value::Object(o), Some(slot)) = (v, rt.realm.intl_slot) else {
        return None;
    };
    if !matches!(rt.heap.obj(o).kind, ObjKind::Ordinary) {
        return None;
    }
    match crate::vm::props::get_data_quiet(rt, o, Key::Sym(slot)) {
        Some(Value::String(s)) => Some(rt.heap.str(s).to_rust()),
        _ => None,
    }
}

impl Runtime {
    /// Instala os embutidos que não são nativos: auxiliares de iterador,
    /// `DisposableStack`, `Atomics`, `Intl.Locale`... Quem embute chama uma
    /// vez por realm, antes do código da página.
    pub fn install_extras(&mut self) -> Result<(), JsError> {
        let f = self.eval_script(SOURCE, "rush:extras.js")?;
        self.run_extras(f)
    }

    /// O bytecode de [`Runtime::install_extras`], para embutir.
    pub fn compile_extras(&mut self) -> Result<Option<Vec<u8>>, JsError> {
        self.compile_ready(SOURCE, "rush:extras.js")
    }

    /// Como [`Runtime::install_extras`], com o bytecode pronto.
    pub fn install_extras_ready(&mut self, bytes: &'static [u8]) -> Result<(), JsError> {
        let f = self.eval_ready(SOURCE, "rush:extras.js", bytes)?;
        self.run_extras(f)
    }

    fn run_extras(&mut self, f: Value) -> Result<(), JsError> {
        let n = self.new_object();
        self.define_function(n, "isError", is_error, 1);
        self.define_function(n, "brand", brand, 2);
        self.define_function(n, "dados", data, 0);
        self.define_function(n, "fusos", zone_names, 0);
        let g = self.global();
        self.call(f, Value::Undefined, &[g, n]).map(|_| ())
    }
}
