//- Date.UTC e getters UTC
var t = Date.UTC(2024, 1, 29, 13, 45, 30, 250);
var d = new Date(t);
assert.sameValue(d.getUTCFullYear(), 2024);
assert.sameValue(d.getUTCMonth(), 1);
assert.sameValue(d.getUTCDate(), 29);
assert.sameValue(d.getUTCHours(), 13);
assert.sameValue(d.getUTCMinutes(), 45);
assert.sameValue(d.getUTCSeconds(), 30);
assert.sameValue(d.getUTCMilliseconds(), 250);
assert.sameValue(d.getUTCDay(), 4);

//- anos de dois dígitos
assert.sameValue(new Date(Date.UTC(99, 0)).getUTCFullYear(), 1999);
assert.sameValue(Date.UTC(2020), Date.UTC(2020, 0, 1));

//- limites de tempo
assert.sameValue(new Date(8.64e15).getTime(), 8.64e15);
assert(isNaN(new Date(8.64e15 + 1).getTime()));
assert(isNaN(new Date(NaN).getTime()));

//- toISOString de anos estendidos
assert.sameValue(new Date(Date.UTC(-1, 0)).toISOString(), '-000001-01-01T00:00:00.000Z');
assert.sameValue(new Date(Date.UTC(10000, 0)).toISOString(), '+010000-01-01T00:00:00.000Z');
assert.throws(RangeError, function () { new Date(NaN).toISOString(); });

//- parse de formatos ISO
assert.sameValue(Date.parse('2000-01-01T00:00:00Z'), 946684800000);
assert.sameValue(Date.parse('2000-01-01T00:00:00.5+01:00'), 946684800000 - 3600000 + 500);
assert.sameValue(Date.parse('2000-01'), 946684800000);
assert.sameValue(Date.parse('2000'), 946684800000);
assert.sameValue(Date.parse('+002000-01-01T00:00:00Z'), 946684800000);
assert(isNaN(Date.parse('2000-13-01')));
assert(isNaN(Date.parse('lixo')));

//- parse ida e volta de toString e toUTCString
var d = new Date(2001, 8, 9, 1, 46, 40);
assert.sameValue(Date.parse(d.toString()), d.getTime());
assert.sameValue(Date.parse(d.toUTCString()), d.getTime());
assert.sameValue(Date.parse(d.toISOString()), d.getTime());

//- setters normalizam
var d = new Date(Date.UTC(2020, 0, 31));
d.setUTCMonth(1);
assert.sameValue(d.getUTCMonth(), 2);
assert.sameValue(d.getUTCDate(), 2);
d.setUTCDate(0);
assert.sameValue(d.getUTCDate(), 29);
d.setUTCHours(25);
assert.sameValue(d.getUTCDate(), 1);

//- setters com NaN invalidam
var d = new Date(0);
d.setUTCHours(NaN);
assert(isNaN(d.getTime()));

//- Date() sem new devolve string
assert.sameValue(typeof Date(), 'string');
assert.sameValue(typeof new Date(), 'object');

//- construtor com componentes e valor primitivo
assert.sameValue(new Date(new Date(5)).getTime(), 5);
assert.sameValue(new Date('1970-01-01T00:00:00.007Z').getTime(), 7);
assert.sameValue(new Date(2000, 0).getFullYear(), 2000);

//- valueOf e Symbol.toPrimitive
var d = new Date(10);
assert.sameValue(d.valueOf(), 10);
assert.sameValue(d - 0, 10);
assert.sameValue(typeof (d + ''), 'string');
assert.sameValue(d[Symbol.toPrimitive]('number'), 10);
assert.throws(TypeError, function () { d[Symbol.toPrimitive]('x'); });

//- toJSON
assert.sameValue(new Date(0).toJSON(), '1970-01-01T00:00:00.000Z');
assert.sameValue(new Date(NaN).toJSON(), null);
assert.sameValue(Date.prototype.toJSON.call({ toISOString: function () { return 'x'; } }), 'x');

//- métodos exigem Date
assert.throws(TypeError, function () { Date.prototype.getTime.call({}); });

//- Date.now é número inteiro
var n = Date.now();
assert.sameValue(typeof n, 'number');
assert.sameValue(n % 1, 0);

//- getYear e setYear (Annex B)
var d = new Date(Date.UTC(2000, 0, 1, 12));
assert.sameValue(d.getYear(), 100);
d.setYear(99);
assert.sameValue(d.getFullYear(), 1999);

//- toString formata como no V8 em UTC
var d = new Date(0);
assert.sameValue(d.toUTCString(), 'Thu, 01 Jan 1970 00:00:00 GMT');
assert.sameValue(d.toDateString().length, 15);
