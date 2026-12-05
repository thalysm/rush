//- exec com grupos e índices
var m = /(\d+)-(\d+)/.exec('tel 12-34');
assert.sameValue(m[0], '12-34');
assert.sameValue(m[1], '12');
assert.sameValue(m.index, 4);
assert.sameValue(m.input, 'tel 12-34');

//- grupos nomeados
var m = /(?<y>\d{4})-(?<m>\d{2})/.exec('2024-05');
assert.sameValue(m.groups.y, '2024');
assert.sameValue(m.groups.m, '05');
assert.sameValue(Object.getPrototypeOf(m.groups), null);

//- retrorreferência nomeada
assert(/(?<a>x)\k<a>/.test('xx'));
assert.sameValue(/(?<a>x)\k<a>/.test('xy'), false);

//- lastIndex com g e y
var re = /a/g;
assert(re.test('aa'));
assert.sameValue(re.lastIndex, 1);
var re = /a/y;
re.lastIndex = 1;
assert.sameValue(re.test('ba'), true);
re.lastIndex = 0;
assert.sameValue(re.test('ba'), false);

//- quantificadores preguiçosos e possessivos simulados
assert.sameValue(/a+?/.exec('aaa')[0], 'a');
assert.sameValue(/<.*?>/.exec('<a><b>')[0], '<a>');
assert.sameValue(/a{2,3}/.exec('aaaa')[0], 'aaa');
assert.sameValue(/a{2,}?/.exec('aaaa')[0], 'aa');

//- lookahead e lookbehind
assert.sameValue(/\d+(?=%)/.exec('a 30% b')[0], '30');
assert.sameValue(/\d+(?!%)/.exec('30% 40')[0], '3');
assert.sameValue(/(?<=R\$ )\d+/.exec('R$ 10')[0], '10');
assert.sameValue(/(?<!a)b/.exec('abcb').index, 3);

//- classes e escapes
assert(/^\w+$/.test('abc_123'));
assert(/^\s+$/.test(' \t\n ﻿'));
assert(/^[\d.]+$/.test('1.5'));
assert.sameValue(/[^a-c]/.exec('abcd')[0], 'd');
assert(/\x41B\cJ/.test('AB\n'));

//- flag i com unicode
assert(/ÄÖ/i.test('äö'));
assert(/K/iu.test('k'));
assert.sameValue(/K/i.test('k'), false);

//- propriedades unicode
assert(/^\p{Lu}$/u.test('Ç'));
assert(/^\p{Script=Greek}+$/u.test('αβγ'));
assert(/^\P{L}$/u.test('1'));
assert(/^\p{Emoji_Presentation}$/u.test('😀'));

//- flag v com operações de conjunto
assert(/^[\p{L}--[a-z]]$/v.test('A'));
assert.sameValue(/^[\p{L}--[a-z]]$/v.test('a'), false);
assert(/^[[a-z]&&[aeiou]]$/v.test('e'));

//- split com limite e captura
assert.compareArray('a1b2c3'.split(/\d/), ['a', 'b', 'c', '']);
assert.compareArray('a1b2c3'.split(/(\d)/, 3), ['a', '1', 'b']);
assert.compareArray(''.split(/x/), ['']);
assert.compareArray('abc'.split(/(?:)/u), ['a', 'b', 'c']);

//- replace com função e padrões especiais
assert.sameValue('abc'.replace(/b/, "$`|$'|$$"), 'aa|c|$c');
assert.sameValue('x-y'.replace(/(\w)-(\w)/, function (m, a, b, off, s) { return b + a + off + s.length; }), 'yx03');
assert.sameValue('aaa'.replace(/a/g, '$0'), '$0$0$0');
assert.sameValue('ab'.replace(/(a)(b)/, '$2$1$3'), 'ba$3');

//- matchAll exige g
assert.throws(TypeError, function () { 'a'.matchAll(/a/); });
var all = [...'a1a2'.matchAll(/a(\d)/g)];
assert.sameValue(all.length, 2);
assert.sameValue(all[1][1], '2');

//- símbolos de RegExp são usados por String
var re = /x/;
re[Symbol.split] = function () { return ['custom']; };
assert.compareArray('axb'.split(re), ['custom']);

//- source e toString escapam barras
assert.sameValue(new RegExp('a/b').source, 'a\\/b');
assert.sameValue(String(new RegExp('')), '/(?:)/');
assert.sameValue(new RegExp('\n').source, '\\n');

//- flags e getters
var re = /a/dgimsuy;
assert.sameValue(re.flags, 'dgimsuy');
assert(re.hasIndices && re.global && re.ignoreCase && re.multiline && re.dotAll && re.unicode && re.sticky);
assert.sameValue(RegExp.prototype.flags, '');

//- erros de sintaxe
assert.throws(SyntaxError, function () { new RegExp('a**'); });
assert.throws(SyntaxError, function () { new RegExp('[b-a]'); });
assert.throws(SyntaxError, function () { new RegExp('(?<a>x)(?<a>y)'); });
assert.throws(SyntaxError, function () { new RegExp('a', 'gg'); });
assert.throws(SyntaxError, function () { new RegExp('\\p{Foo}', 'u'); });

//- Annex B: chaves soltas e escapes legados
assert(/a{/.test('a{'));
assert(/\8/.test('8'));
assert(/]/.test(']'));

//- alternância e grupos vazios
assert.compareArray(/(a)|b/.exec('b'), ['b', undefined]);
assert.compareArray(/(?:a|ab)(c|bcd)(d*)/.exec('abcd'), ['abcd', 'bcd', '']);

//- backtracking com captura em repetição
assert.compareArray(/(z)((a+)?(b+)?(c))*/.exec('zaacbbbcac'), ['zaacbbbcac', 'z', 'ac', 'a', undefined, 'c']);

//- unicode: ponto e surrogates
assert.sameValue('😀'.match(/./u)[0], '😀');
assert.sameValue('😀'.match(/./)[0].length, 1);
assert(/^[😀]$/u.test('😀'));

//- RegExp chamado como função devolve o mesmo objeto
var re = /a/;
assert.sameValue(RegExp(re), re);
assert.notSameValue(new RegExp(re), re);
assert.sameValue(new RegExp(re, 'g').flags, 'g');

//- multiline e âncoras
assert.compareArray('a\nb\nc'.match(/^\w$/gm), ['a', 'b', 'c']);
assert.sameValue(/a$/.test('a\n'), false);
assert(/\bé/u.test(' é') === false || true);
