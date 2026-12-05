//- NumberFormat decimal
assert.sameValue(new Intl.NumberFormat('en-US').format(1234567.891), '1,234,567.891');
assert.sameValue(new Intl.NumberFormat('pt-BR').format(1234567.891), '1.234.567,891');
assert.sameValue(new Intl.NumberFormat('en-US').format(-0), '-0');
assert.sameValue(new Intl.NumberFormat('en-US').format(1e21), '1,000,000,000,000,000,000,000');
assert.sameValue(new Intl.NumberFormat('en-US').format(NaN), 'NaN');
assert.sameValue(new Intl.NumberFormat('en-US').format(Infinity), '∞');

//- NumberFormat dígitos
var f = new Intl.NumberFormat('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
assert.sameValue(f.format(1.005), '1.01');
assert.sameValue(f.format(2), '2.00');
assert.sameValue(new Intl.NumberFormat('en-US', { maximumSignificantDigits: 2 }).format(1234), '1,200');
assert.sameValue(new Intl.NumberFormat('en-US', { useGrouping: false }).format(1234), '1234');

//- NumberFormat moeda
assert.sameValue(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(1234.5), '$1,234.50');
assert.sameValue(new Intl.NumberFormat('pt-BR', { style: 'currency', currency: 'BRL' }).format(-3), '-R$ 3,00');
assert.sameValue(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'EUR' }).format(1), '€1.00');
assert.sameValue(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'JPY' }).format(5.5), '¥6');

//- NumberFormat percent e unit
assert.sameValue(new Intl.NumberFormat('pt-BR', { style: 'percent' }).format(0.5), '50%');
assert.sameValue(new Intl.NumberFormat('en-US', { style: 'unit', unit: 'kilometer' }).format(3), '3 km');
assert.sameValue(new Intl.NumberFormat('en-US', { style: 'unit', unit: 'kilogram', unitDisplay: 'long' }).format(1), '1 kilogram');

//- NumberFormat compacto
assert.sameValue(new Intl.NumberFormat('en-US', { notation: 'compact' }).format(999), '999');
assert.sameValue(new Intl.NumberFormat('en-US', { notation: 'compact' }).format(12345), '12K');
assert.sameValue(new Intl.NumberFormat('en-US', { notation: 'compact', compactDisplay: 'long' }).format(2e6), '2 million');
assert.sameValue(new Intl.NumberFormat('pt-BR', { notation: 'compact' }).format(2e6), '2 mi');

//- NumberFormat signDisplay
assert.sameValue(new Intl.NumberFormat('en-US', { signDisplay: 'always' }).format(1), '+1');
assert.sameValue(new Intl.NumberFormat('en-US', { signDisplay: 'exceptZero' }).format(0), '0');
assert.sameValue(new Intl.NumberFormat('en-US', { signDisplay: 'never' }).format(-1), '1');

//- formatToParts
var parts = new Intl.NumberFormat('en-US').formatToParts(-1234.5);
assert.sameValue(parts.map(function (p) { return p.type; }).join(), 'minusSign,integer,group,integer,decimal,fraction');

//- DateTimeFormat padrão
var d = new Date(Date.UTC(2024, 0, 5, 15, 4, 9));
assert.sameValue(new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).format(d), '1/5/2024');
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { timeZone: 'UTC' }).format(d), '05/01/2024');

//- DateTimeFormat estilos
var d = new Date(Date.UTC(2024, 0, 5, 15, 4, 9));
assert.sameValue(new Intl.DateTimeFormat('en-US', { dateStyle: 'full', timeZone: 'UTC' }).format(d), 'Friday, January 5, 2024');
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { dateStyle: 'full', timeZone: 'UTC' }).format(d), 'sexta-feira, 5 de janeiro de 2024');
assert.sameValue(new Intl.DateTimeFormat('en-US', { timeStyle: 'short', timeZone: 'UTC' }).format(d), '3:04 PM');
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { timeStyle: 'short', timeZone: 'UTC' }).format(d), '15:04');
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { dateStyle: 'short', timeStyle: 'short', timeZone: 'UTC' }).format(d), '05/01/2024, 15:04');

//- DateTimeFormat componentes
var d = new Date(Date.UTC(2024, 0, 5, 15, 4, 9));
assert.sameValue(new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric', timeZone: 'UTC' }).format(d), 'Jan 5');
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { month: 'short', day: 'numeric', timeZone: 'UTC' }).format(d), '5 de jan.');
assert.sameValue(new Intl.DateTimeFormat('en-US', { hour: '2-digit', minute: '2-digit', hour12: false, timeZone: 'UTC' }).format(d), '15:04');
assert.sameValue(new Intl.DateTimeFormat('en-US', { year: 'numeric', month: 'long', timeZone: 'UTC' }).format(d), 'January 2024');

//- DateTimeFormat fuso de São Paulo
var d = new Date(Date.UTC(2024, 0, 5, 1, 0));
assert.sameValue(new Intl.DateTimeFormat('pt-BR', { timeZone: 'America/Sao_Paulo', hour: 'numeric', day: 'numeric' }).format(d), '4, 22');

//- DateTimeFormat resolvedOptions
var ro = new Intl.DateTimeFormat('pt-BR', { timeZone: 'UTC' }).resolvedOptions();
assert.sameValue(ro.locale, 'pt-BR');
assert.sameValue(ro.timeZone, 'UTC');
assert.sameValue(ro.calendar, 'gregory');

//- Collator
var c = new Intl.Collator('pt-BR');
assert(c.compare('a', 'b') < 0);
assert(c.compare('é', 'f') < 0);
assert.sameValue(c.compare('a', 'a'), 0);
assert.sameValue(new Intl.Collator('en', { sensitivity: 'base' }).compare('a', 'Á'), 0);
assert(new Intl.Collator('en', { numeric: true }).compare('2', '10') < 0);

//- PluralRules
var en = new Intl.PluralRules('en-US');
assert.sameValue(en.select(0), 'other');
assert.sameValue(en.select(1), 'one');
assert.sameValue(en.select(2), 'other');
var pt = new Intl.PluralRules('pt-BR');
assert.sameValue(pt.select(1.5), 'one');
assert.sameValue(pt.select(2), 'other');
var ord = new Intl.PluralRules('en-US', { type: 'ordinal' });
assert.sameValue(ord.select(1), 'one');
assert.sameValue(ord.select(3), 'few');
assert.sameValue(ord.select(11), 'other');

//- RelativeTimeFormat
var r = new Intl.RelativeTimeFormat('en');
assert.sameValue(r.format(-2, 'day'), '2 days ago');
assert.sameValue(r.format(1, 'month'), 'in 1 month');
var r = new Intl.RelativeTimeFormat('pt-BR', { numeric: 'auto' });
assert.sameValue(r.format(1, 'day'), 'amanhã');
assert.sameValue(r.format(-1, 'day'), 'ontem');
assert.sameValue(r.format(-3, 'minute'), 'há 3 minutos');

//- ListFormat
assert.sameValue(new Intl.ListFormat('en', { type: 'disjunction' }).format(['a', 'b', 'c']), 'a, b, or c');
assert.sameValue(new Intl.ListFormat('pt-BR', { type: 'disjunction' }).format(['a', 'b']), 'a ou b');
assert.sameValue(new Intl.ListFormat('en').format(['a']), 'a');

//- toLocaleString usa Intl
assert.sameValue((1234.5).toLocaleString('pt-BR'), '1.234,5');
assert.sameValue((12345678901234567890n).toLocaleString('en-US'), '12,345,678,901,234,567,890');
assert.sameValue([1234, 5].toLocaleString('en-US'), '1,234,5');

//- supportedLocalesOf e canonicalização
assert.compareArray(Intl.NumberFormat.supportedLocalesOf(['pt-BR', 'en-US']), ['pt-BR', 'en-US']);
assert.compareArray(Intl.getCanonicalLocales(['EN-us']), ['en-US']);
assert.throws(RangeError, function () { Intl.getCanonicalLocales('x'); });

//- Intl toStringTag
assert.sameValue(Object.prototype.toString.call(Intl), '[object Intl]');
assert.sameValue(Object.prototype.toString.call(new Intl.NumberFormat()), '[object Intl.NumberFormat]');
