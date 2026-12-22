  // -------------------------------------------- Web Cryptography API
  // Aqui ficam as regras (algoritmos, usos, formatos); as contas são do
  // nativo: resumos e HMAC em subtle.rs, o resto em cng.rs.
  // O material das chaves fica fora do alcance da página: `keys` guarda, por
  // CryptoKey, `m`: bytes de uma chave secreta ou as partes de uma
  // assimétrica (ver cng.rs).
  var keys = new WeakMap();
  function CryptoKey() { illegal(); }
  G.CryptoKey = CryptoKey;
  function makeKey(type, extractable, algorithm, usages, material) {
    var k = Object.create(CryptoKey.prototype);
    def(k, '_v', { type: type, extractable: extractable, algorithm: algorithm, usages: usages });
    keys.set(k, material);
    return k;
  }
  // Para guardar (IndexedDB) ou mandar a outra thread (platform.js).
  function packKey(k) { return [k._v.type, k._v.extractable, k._v.algorithm, k._v.usages, keys.get(k)]; }
  function unpackKey(p) { return makeKey(p[0], p[1], p[2], p[3], p[4]); }

  var subtleCrypto = (function () {
    function err(name, msg) { return new DOMException(msg, name); }
    function unsupported(what) { return err('NotSupportedError', what || 'Algorithm: Unrecognized name'); }
    function dataError(msg) { return err('DataError', msg || ''); }
    function opError(msg) { return err('OperationError', msg || ''); }
    function accessError(msg) { return err('InvalidAccessError', msg); }

    // Cópia dos bytes de um ArrayBuffer ou de uma visão dele.
    function take(v, what) {
      if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength).slice();
      if (tagOf.call(v) === '[object ArrayBuffer]' || tagOf.call(v) === '[object SharedArrayBuffer]') return new Uint8Array(v).slice();
      throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
    }
    function out(b, msg) {
      if (!b) throw opError(msg || 'The operation failed for an operation-specific reason');
      return b.buffer;
    }
    function b64url(b) {
      var s = '';
      for (var i = 0; i < b.length; i += 4096) s += String.fromCharCode.apply(null, b.subarray(i, i + 4096));
      return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
    }
    function unb64url(o, k) {
      var s = o[k];
      if (typeof s !== 'string' || /[^\w-]/.test(s)) throw dataError('The JWK member "' + k + '" could not be base64url decoded or is missing');
      try { s = atob(s.replace(/-/g, '+').replace(/_/g, '/')); } catch (e) { throw dataError('The JWK member "' + k + '" could not be base64url decoded'); }
      return Uint8Array.from(s, function (c) { return c.charCodeAt(0); });
    }
    // As partes de uma chave viajam num bloco só: tamanho (4 bytes) e bytes.
    function join(parts) {
      var n = 0;
      parts.forEach(function (p) { n += 4 + p.length; });
      var b = new Uint8Array(n), v = new DataView(b.buffer), at = 0;
      parts.forEach(function (p) { v.setUint32(at, p.length); b.set(p, at + 4); at += 4 + p.length; });
      return b;
    }
    function split(b) {
      var v = new DataView(b.buffer, b.byteOffset, b.byteLength), l = [];
      for (var at = 0; at < b.length;) { var n = v.getUint32(at); l.push(b.slice(at + 4, at + 4 + n)); at += 4 + n; }
      return l;
    }

    // ------------------------------------------------------ algoritmos
    var HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512'];
    var CURVES = { 'P-256': 'ES256', 'P-384': 'ES384', 'P-521': 'ES512' };
    var SIGN = ['sign', 'verify'], CRYPT = ['encrypt', 'decrypt', 'wrapKey', 'unwrapKey'], DERIVE = ['deriveKey', 'deriveBits'];
    // `usages`: [secreta] ou [pública, privada]. `jwk`: o nome do algoritmo.
    var ALGS = {
      'AES-CBC': { aes: 'CBC', usages: [CRYPT] },
      'AES-CTR': { aes: 'CTR', usages: [CRYPT] },
      'AES-GCM': { aes: 'GCM', usages: [CRYPT] },
      'AES-KW': { aes: 'KW', usages: [['wrapKey', 'unwrapKey']] },
      'HMAC': { usages: [SIGN] },
      'RSASSA-PKCS1-v1_5': { rsa: 'RS', usages: [['verify'], ['sign']] },
      'RSA-PSS': { rsa: 'PS', usages: [['verify'], ['sign']] },
      'RSA-OAEP': { rsa: 'RSA-OAEP', usages: [['encrypt', 'wrapKey'], ['decrypt', 'unwrapKey']] },
      'ECDSA': { ec: 1, usages: [['verify'], ['sign']] },
      'ECDH': { ec: 1, usages: [[], DERIVE] },
      'X25519': { ec: 1, usages: [[], DERIVE] },
      'HKDF': { kdf: 1, usages: [DERIVE] },
      'PBKDF2': { kdf: 1, usages: [DERIVE] }
    };
    HASHES.forEach(function (h) { ALGS[h] = { hash: 1 }; });
    var NAMES = {};
    Object.keys(ALGS).forEach(function (k) { NAMES[k.toUpperCase()] = k; });

    function nameOf(a, what) {
      if (typeof a === 'string') return a;
      if (a === null || typeof a !== 'object' && typeof a !== 'function') return String(a);
      if (a.name === undefined) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': Algorithm: name: Missing or not a string");
      return String(a.name);
    }
    // O algoritmo com o nome oficial, se serve à operação (`ok`).
    function algOf(a, what, ok) {
      var name = NAMES[nameOf(a, what).toUpperCase()], d = name && ALGS[name];
      if (!d || !ok(d, name)) throw unsupported();
      var o = Object.assign({}, typeof a === 'string' ? null : a);
      o.name = name;
      o.def = d;
      return o;
    }
    function hashOf(a, what) {
      if (a === undefined || a === null) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': Algorithm: hash: Missing or not an AlgorithmIdentifier");
      return algOf(a, what, function (d) { return d.hash; }).name;
    }
    function bitsOf(h) { return Number(h.slice(4)) === 1 ? 160 : Number(h.slice(4)); }
    function blockOf(h) { return bitsOf(h) > 256 ? 1024 : 512; }
    function curveOf(a, what) {
      if (a.name === 'X25519') return 'X25519';
      if (a.namedCurve === undefined) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': EcKeyAlgorithm: namedCurve: Missing or not a string");
      if (!CURVES[a.namedCurve]) throw unsupported('EcKeyAlgorithm: Unrecognized namedCurve');
      return String(a.namedCurve);
    }
    function integer(v, what, max) {
      v = Number(v);
      if (!(v >= 0 && v <= (max || 0xffffffff))) throw new TypeError(what + ': Outside of numeric range');
      return Math.floor(v);
    }
    function aesLength(n) {
      if (n !== 128 && n !== 192 && n !== 256) throw opError('AES key length must be 128, 192, or 256 bits');
      return n;
    }

    // ------------------------------------------------------------ usos
    var USAGES = ['encrypt', 'decrypt', 'sign', 'verify', 'deriveKey', 'deriveBits', 'wrapKey', 'unwrapKey'];
    function usagesOf(l, what) {
      l = Array.from(l, String);
      l.forEach(function (u) {
        if (USAGES.indexOf(u) < 0) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': The provided value '" + u + "' is not a valid enum value of type KeyUsage.");
      });
      return USAGES.filter(function (u) { return l.indexOf(u) >= 0; });
    }
    function only(usages, allowed) { return usages.filter(function (u) { return allowed.indexOf(u) >= 0; }); }
    function checkUsages(usages, allowed) {
      if (only(usages, allowed).length !== usages.length) throw err('SyntaxError', 'Cannot create a key using the specified key usages.');
    }
    function notEmpty(usages) {
      if (!usages.length) throw err('SyntaxError', 'Usages cannot be empty when creating a key.');
    }
    // A chave serve a esta operação?
    function allow(key, a, usage) {
      if (!keys.has(key)) throw new TypeError("parameter is not of type 'CryptoKey'.");
      if (key._v.algorithm.name !== a.name) throw accessError('key.algorithm does not match that of operation');
      if (key._v.usages.indexOf(usage) < 0) throw accessError('key.usages does not permit this operation');
      return keys.get(key);
    }

    // ----------------------------------------------------- importação
    var RSA_PARTS = ['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'];
    function jwkAlg(a, bits) {
      if (a.def.aes) return 'A' + bits + a.def.aes;
      if (a.def.rsa === 'RSA-OAEP') return a.hash === 'SHA-1' ? 'RSA-OAEP' : 'RSA-OAEP-' + bitsOf(a.hash);
      return (a.def.rsa || 'HS') + (a.hash === 'SHA-1' ? 1 : bitsOf(a.hash));
    }
    function checkJwk(o, kty, a, extractable, usages, alg) {
      if (o.kty !== kty) throw dataError('The JWK "kty" member was not "' + kty + '"');
      if (o.use !== undefined && usages.length && o.use !== (a.def.usages[0] === SIGN || a.def.usages[0][0] === 'verify' ? 'sig' : 'enc')) throw dataError('The JWK "use" member was inconsistent with that specified by the Web Crypto call. The JWK usage must be a superset of those requested');
      if (o.key_ops !== undefined) {
        var ops = Array.from(o.key_ops);
        if (new Set(ops).size !== ops.length || only(usages, ops).length !== usages.length) throw dataError('The JWK "key_ops" member was inconsistent with that specified by the Web Crypto call. The JWK usage must be a superset of those requested');
      }
      if (o.ext === false && extractable) throw dataError('The JWK "ext" member was inconsistent with that specified by the Web Crypto call');
      if (alg && o.alg !== undefined && o.alg !== alg) throw dataError('The JWK "alg" member was inconsistent with that specified by the Web Crypto call');
    }
    function importSecret(format, data, a, extractable, usages) {
      checkUsages(usages, a.def.usages[0]);
      var raw;
      if (a.def.kdf) {
        if (format !== 'raw') throw unsupported('Unsupported import key format for algorithm');
        if (extractable) throw err('SyntaxError', 'Cannot create a key using the specified key usages.');
        raw = data;
      } else if (format === 'raw') raw = data;
      else if (format === 'jwk') {
        checkJwk(data, 'oct', a, extractable, usages, null);
        raw = unb64url(data, 'k');
        var want = jwkAlg(a, raw.length * 8);
        if (data.alg !== undefined && data.alg !== want) throw dataError('The JWK "alg" member was inconsistent with that specified by the Web Crypto call');
      } else throw unsupported('Unsupported import key format for algorithm');
      var alg = { name: a.name };
      if (a.def.aes) {
        alg.length = raw.length * 8;
        if (alg.length !== 128 && alg.length !== 192 && alg.length !== 256) throw dataError('AES key data must be 128 or 256 bits');
      } else if (a.name === 'HMAC') {
        if (!raw.length) throw dataError('HMAC key data must not be empty');
        var bits = raw.length * 8;
        if (a.length !== undefined) {
          var n = integer(a.length, 'HmacImportParams: length');
          if (n > bits || n <= bits - 8) throw dataError('The optional HMAC key length must be shorter than the key data, and by no more than 7 bits.');
          if (n % 8) raw[raw.length - 1] &= 0xff00 >> n % 8;
          bits = n;
        }
        alg.hash = { name: a.hash };
        alg.length = bits;
      }
      notEmpty(usages);
      return makeKey('secret', extractable, alg, usages, raw);
    }
    function rsaAlgorithm(name, m, hash) {
      var n = m[0], z = 0;
      while (z < n.length && !n[z]) z++;
      return { name: name, modulusLength: (n.length - z) * 8 - Math.clz32(n[z]) + 24, publicExponent: m[1].slice(), hash: { name: hash } };
    }
    function importPair(format, data, a, extractable, usages, what) {
      var kind = a.def.rsa ? 'RSA' : curveOf(a, what), okp = kind === 'X25519', isPrivate = false, m;
      if (format === 'jwk') {
        isPrivate = data.d !== undefined;
        checkUsages(usages, a.def.usages[isPrivate ? 1 : 0]);
        checkJwk(data, a.def.rsa ? 'RSA' : okp ? 'OKP' : 'EC', a, extractable, usages, a.def.rsa ? jwkAlg(a) : a.name === 'ECDSA' ? CURVES[kind] : null);
        if (a.def.rsa) {
          if (data.oth !== undefined) throw unsupported('The JWK "oth" member is not supported');
          m = RSA_PARTS.slice(0, isPrivate ? 8 : 2).map(function (k) { return unb64url(data, k); });
        } else {
          if (data.crv !== kind) throw dataError('The JWK "crv" member did not match the algorithm');
          m = (okp ? ['x', 'd'] : ['x', 'y', 'd']).slice(0, isPrivate ? 3 : okp ? 1 : 2).map(function (k) { return unb64url(data, k); });
          var size = okp ? 32 : Math.ceil(Number(kind.slice(2)) / 8);
          m.forEach(function (p) { if (p.length !== size) throw dataError('The JWK coordinates have the wrong length'); });
        }
      } else {
        if (format === 'raw' && a.def.ec) m = N.keyRead('raw', kind, data);
        else if (format === 'spki' || format === 'pkcs8') {
          isPrivate = format === 'pkcs8';
          m = N.keyRead(format, kind, data);
        } else throw unsupported('Unsupported import key format for algorithm');
        checkUsages(usages, a.def.usages[isPrivate ? 1 : 0]);
        if (!m) throw dataError();
        m = split(m);
      }
      if (isPrivate) notEmpty(usages);
      m = N.keyCheck(kind, isPrivate, join(m));
      if (!m) throw dataError();
      m = split(m);
      var alg = a.def.rsa ? rsaAlgorithm(a.name, m, a.hash) : okp ? { name: a.name } : { name: a.name, namedCurve: kind };
      return makeKey(isPrivate ? 'private' : 'public', extractable, alg, usages, m);
    }
    function importOf(alg, what) {
      var a = algOf(alg, what, function (d) { return d.usages; });
      if (a.name === 'HMAC' || a.def.rsa) a.hash = hashOf(a.hash, what);
      if (a.def.ec) curveOf(a, what);
      return a;
    }
    function doImport(format, data, a, extractable, usages, what) {
      return (a.def.rsa || a.def.ec ? importPair : importSecret)(format, data, a, extractable, usages, what);
    }

    // ----------------------------------------------------- exportação
    function doExport(format, key) {
      var v = key._v, m = keys.get(key), a = { name: v.algorithm.name, def: ALGS[v.algorithm.name], hash: v.algorithm.hash && v.algorithm.hash.name };
      if (a.def.kdf) throw unsupported('Operation is not supported');
      if (!v.extractable) throw accessError('key is not extractable');
      var kind = a.def.rsa ? 'RSA' : v.algorithm.namedCurve || 'X25519';
      if (format === 'jwk') {
        var o = {}, okp = kind === 'X25519';
        if (v.type === 'secret') { o.kty = 'oct'; o.k = b64url(m); o.alg = jwkAlg(a, m.length * 8); } else if (a.def.rsa) {
          o.kty = 'RSA';
          o.alg = jwkAlg(a);
          m.forEach(function (p, i) { o[RSA_PARTS[i]] = b64url(p); });
        } else {
          o.kty = okp ? 'OKP' : 'EC';
          o.crv = kind;
          m.forEach(function (p, i) { o[(okp ? ['x', 'd'] : ['x', 'y', 'd'])[i]] = b64url(p); });
        }
        o.key_ops = v.usages.slice();
        o.ext = true;
        return o;
      }
      if (v.type === 'secret') {
        if (format !== 'raw') throw unsupported('Unsupported export key format for algorithm');
        return m.slice().buffer;
      }
      var want = format === 'pkcs8' ? 'private' : format === 'spki' || format === 'raw' && a.def.ec ? 'public' : null;
      if (!want) throw unsupported('Unsupported export key format for algorithm');
      if (v.type !== want) throw accessError('The key is not of the expected type');
      return out(N.keyWrite(format, kind, join(m)));
    }

    // ----------------------------------------------------- operações
    function aes(a, m, data, encrypt, what) {
      var iv = null, aad = null, n = 0;
      function param(k, size) {
        if (a[k] === undefined) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': " + a.name + ' parameters: ' + k + ': Missing or not a BufferSource');
        var b = take(a[k], what);
        if (size && b.length !== size) throw opError(k + ' must be ' + size + ' bytes');
        return b;
      }
      if (a.name === 'AES-CBC') iv = param('iv', 16);
      else if (a.name === 'AES-CTR') {
        iv = param('counter', 16);
        n = integer(a.length, 'AesCtrParams: length', 255);
        if (n < 1 || n > 128) throw opError('counter length must be between 1 and 128');
      } else {
        iv = param('iv');
        if (!iv.length) throw opError('iv must not be empty');
        if (a.additionalData !== undefined) aad = take(a.additionalData, what);
        n = a.tagLength === undefined ? 128 : integer(a.tagLength, 'AesGcmParams: tagLength', 255);
        if ([32, 64, 96, 104, 112, 120, 128].indexOf(n) < 0) throw opError('The tag length is invalid: Must be 32, 64, 96, 104, 112, 120, or 128 bits');
        if (!encrypt && data.length < n / 8) throw opError('The provided data is too small');
      }
      return out(N.aes(a.def.aes, encrypt, m, iv, data, aad, n), '');
    }
    function crypt(a, m, key, data, encrypt, what) {
      if (a.def.aes) return aes(a, m, data, encrypt, what);
      return out(N.rsa(encrypt ? 'encrypt' : 'decrypt', key._v.algorithm.hash.name, join(m), data, a.label === undefined ? null : take(a.label, what), 0));
    }
    // assinatura (`sig` ausente) ou conferência
    function signature(a, m, key, data, sig, what) {
      var alg = key._v.algorithm, hash = a.name === 'ECDSA' ? hashOf(a.hash, what) : alg.hash.name, r;
      if (a.name === 'HMAC') return sig ? N.subtleVerifyHmac(hash, m, sig, data) : out(N.subtleHmac(hash, m, data));
      if (a.name === 'ECDSA') r = N.ec(sig ? 'verify' : 'sign', alg.namedCurve, join(m), data, sig, hash);
      else {
        var salt = -1;
        if (a.name === 'RSA-PSS') {
          if (a.saltLength === undefined) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': RsaPssParams: saltLength: Missing required property");
          salt = integer(a.saltLength, 'RsaPssParams: saltLength');
        }
        r = N.rsa(sig ? 'verify' : 'sign', hash, join(m), data, sig, salt);
      }
      return sig ? r === true : out(r);
    }
    function derive(a, key, length, what) {
      var m = keys.get(key), bytes, full;
      if (a.def.ec) {
        var peer = a.public;
        if (!keys.has(peer)) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': EcdhKeyDeriveParams: public: Must be a CryptoKey");
        if (peer._v.type !== 'public') throw accessError('The public parameter for ECDH key derivation is not a public EC key');
        if (peer._v.algorithm.name !== a.name || peer._v.algorithm.namedCurve !== key._v.algorithm.namedCurve) throw accessError("The public parameter for ECDH key derivation is for a different named curve");
        full = N.ec('derive', key._v.algorithm.namedCurve || 'X25519', join(m), join(keys.get(peer)), null, '');
        if (!full || a.name === 'X25519' && full.every(function (b) { return !b; })) throw opError();
        if (length === null) return full;
        if (length > full.length * 8) throw opError('Length specified for ECDH key derivation is too large. Maximum allowed is ' + full.length * 8 + ' bits');
        bytes = full.slice(0, Math.ceil(length / 8));
        if (length % 8) bytes[bytes.length - 1] &= 0xff00 >> length % 8;
        return bytes;
      }
      if (length === null || length % 8) throw opError('The length provided for ' + a.name + ' is ' + (length === null ? 'null' : 'not a multiple of 8 bits') + '.');
      var hash = hashOf(a.hash, what), r;
      if (a.name === 'PBKDF2') {
        var turns = integer(a.iterations, 'Pbkdf2Params: iterations');
        if (!turns) throw opError('PBKDF2 requires iterations > 0');
        r = N.subtlePbkdf2(hash, m, take(a.salt, what), turns, length / 8);
      } else r = N.subtleHkdf(hash, m, take(a.salt, what), take(a.info, what), length / 8);
      if (!r) throw opError('The length provided for HKDF is too large.');
      return r;
    }
    function derivable(d) { return d.usages && d.usages[d.usages.length - 1] === DERIVE; }
    function generate(alg, extractable, usages, what) {
      var a = algOf(alg, what, function (d) { return d.usages && !d.kdf; });
      if (!a.def.rsa && !a.def.ec) {
        checkUsages(usages, a.def.usages[0]);
        var n, o = { name: a.name };
        if (a.def.aes) n = o.length = aesLength(integer(a.length, 'AesKeyGenParams: length', 65535));
        else {
          var h = hashOf(a.hash, what);
          n = a.length === undefined ? blockOf(h) : integer(a.length, 'HmacKeyGenParams: length');
          if (!n) throw opError('HMAC key length must not be zero');
          o.hash = { name: h };
          o.length = n;
        }
        notEmpty(usages);
        var raw = G.crypto.getRandomValues(new Uint8Array(Math.ceil(n / 8)));
        if (n % 8) raw[raw.length - 1] &= 0xff00 >> n % 8;
        return makeKey('secret', extractable, o, usages, raw);
      }
      var u = a.def.usages, kind, m, algorithm;
      checkUsages(usages, u[0].concat(u[1]));
      if (a.def.rsa) {
        var hash = hashOf(a.hash, what), bits = integer(a.modulusLength, 'RsaHashedKeyGenParams: modulusLength');
        var e = take(a.publicExponent, what), value = e.reduce(function (s, b) { return s * 256 + b; }, 0);
        if (value !== 65537) throw opError('The publicExponent must be 65537');
        if (bits < 512 || bits > 16384 || bits % 64) throw opError('The modulus length must be a multiple of 64 bits between 512 and 16384');
        m = N.keyGenerate('RSA', bits);
        if (m) algorithm = rsaAlgorithm(a.name, split(m), hash);
      } else {
        kind = curveOf(a, what);
        m = N.keyGenerate(kind, 0);
        algorithm = kind === 'X25519' ? { name: a.name } : { name: a.name, namedCurve: kind };
      }
      if (!m) throw unsupported('Operation is not supported');
      var secret = only(usages, u[1]);
      notEmpty(secret);
      m = split(m);
      return {
        publicKey: makeKey('public', true, algorithm, only(usages, u[0]), m.slice(0, a.def.rsa ? 2 : m.length - 1)),
        privateKey: makeKey('private', extractable, Object.assign({}, algorithm), secret, m)
      };
    }
    var FORMATS = ['raw', 'spki', 'pkcs8', 'jwk'];
    function formatOf(f, what) {
      f = String(f);
      if (FORMATS.indexOf(f) < 0) throw new TypeError("Failed to execute '" + what + "' on 'SubtleCrypto': 1st argument value '" + f + "' is not a valid enum value of type KeyFormat.");
      return f;
    }

    // Tudo o que dá errado vira uma promessa recusada.
    var api = {};
    function method(name, args, f) {
      var g = { m: function () {
        var l = arguments;
        return new Promise(function (ok) {
          if (l.length < args) throw new TypeError("Failed to execute '" + name + "' on 'SubtleCrypto': " + args + ' arguments required, but only ' + l.length + ' present.');
          ok(f.apply(null, l));
        });
      } }.m;
      Object.defineProperty(g, 'name', { value: name });
      Object.defineProperty(g, 'length', { value: args });
      api[name] = g;
    }
    function able(op) {
      return function (d) { return op === 'crypt' ? d.aes && d.aes !== 'KW' || d.rsa === 'RSA-OAEP' : d.usages && (d.usages[0] === SIGN || d.usages[0][0] === 'verify'); };
    }
    method('digest', 2, function (alg, data) {
      return out(N.subtleDigest(hashOf(alg, 'digest'), take(data, 'digest')));
    });
    method('encrypt', 3, function (alg, key, data) {
      data = take(data, 'encrypt');
      var a = algOf(alg, 'encrypt', able('crypt'));
      return crypt(a, allow(key, a, 'encrypt'), key, data, true, 'encrypt');
    });
    method('decrypt', 3, function (alg, key, data) {
      data = take(data, 'decrypt');
      var a = algOf(alg, 'decrypt', able('crypt'));
      return crypt(a, allow(key, a, 'decrypt'), key, data, false, 'decrypt');
    });
    method('sign', 3, function (alg, key, data) {
      data = take(data, 'sign');
      var a = algOf(alg, 'sign', able('sign'));
      return signature(a, allow(key, a, 'sign'), key, data, null, 'sign');
    });
    method('verify', 4, function (alg, key, sig, data) {
      sig = take(sig, 'verify');
      data = take(data, 'verify');
      var a = algOf(alg, 'verify', able('sign'));
      return signature(a, allow(key, a, 'verify'), key, data, sig, 'verify');
    });
    method('generateKey', 3, function (alg, extractable, usages) {
      return generate(alg, !!extractable, usagesOf(usages, 'generateKey'), 'generateKey');
    });
    method('importKey', 5, function (format, data, alg, extractable, usages) {
      var w = 'importKey';
      format = formatOf(format, w);
      usages = usagesOf(usages, w);
      if (format !== 'jwk') data = take(data, w);
      else if (data === null || typeof data !== 'object' || ArrayBuffer.isView(data) || tagOf.call(data) === '[object ArrayBuffer]') throw new TypeError("Failed to execute 'importKey' on 'SubtleCrypto': Key data must be an object for JWK import");
      return doImport(format, data, importOf(alg, w), !!extractable, usages, w);
    });
    method('exportKey', 2, function (format, key) {
      format = formatOf(format, 'exportKey');
      if (!keys.has(key)) throw new TypeError("Failed to execute 'exportKey' on 'SubtleCrypto': parameter 2 is not of type 'CryptoKey'.");
      return doExport(format, key);
    });
    method('deriveBits', 2, function (alg, key, length) {
      var a = algOf(alg, 'deriveBits', derivable);
      length = length === undefined || length === null ? null : integer(length, 'length');
      allow(key, a, 'deriveBits');
      return derive(a, key, length, 'deriveBits').buffer;
    });
    method('deriveKey', 5, function (alg, key, type, extractable, usages) {
      var w = 'deriveKey', a = algOf(alg, w, derivable), t = importOf(type, w), n = null;
      usages = usagesOf(usages, w);
      if (t.def.aes) n = aesLength(integer(t.length, 'AesDerivedKeyParams: length', 65535));
      else if (t.name === 'HMAC') {
        n = t.length === undefined ? blockOf(t.hash) : integer(t.length, 'HmacImportParams: length');
        if (!n) throw new TypeError('HMAC length must not be zero');
      } else if (!t.def.kdf) throw unsupported();
      allow(key, a, w);
      return doImport('raw', derive(a, key, n, w), t, !!extractable, usages, w);
    });
    method('wrapKey', 4, function (format, key, wrapping, alg) {
      var w = 'wrapKey';
      format = formatOf(format, w);
      var a = algOf(alg, w, function (d) { return d.aes || able('crypt')(d); }), m = allow(wrapping, a, w);
      if (!keys.has(key)) throw new TypeError("Failed to execute 'wrapKey' on 'SubtleCrypto': parameter 2 is not of type 'CryptoKey'.");
      var data = doExport(format, key);
      data = format === 'jwk' ? N.textEncode(JSON.stringify(data)) : new Uint8Array(data);
      if (a.def.aes === 'KW') {
        if (data.length % 8 || data.length < 16) throw opError('The AES-KW input data length is invalid: not a multiple of 8 bytes');
        return out(N.aes('KW', true, m, null, data, null, 0));
      }
      return crypt(a, m, wrapping, data, true, w);
    });
    method('unwrapKey', 7, function (format, data, unwrapping, alg, type, extractable, usages) {
      var w = 'unwrapKey';
      format = formatOf(format, w);
      data = take(data, w);
      usages = usagesOf(usages, w);
      var a = algOf(alg, w, function (d) { return d.aes || able('crypt')(d); }), t = importOf(type, w), m = allow(unwrapping, a, w);
      var raw = a.def.aes === 'KW' ? out(N.aes('KW', false, m, null, data, null, 0)) : crypt(a, m, unwrapping, data, false, w);
      raw = new Uint8Array(raw);
      if (format === 'jwk') {
        try { raw = JSON.parse(N.decodeStep(raw, 'utf-8', 0)[0]); } catch (e) { throw dataError('wrapped key is not valid JSON'); }
        if (raw === null || typeof raw !== 'object') throw dataError('wrapped key is not a JSON object');
      }
      return doImport(format, raw, t, !!extractable, usages, w);
    });
    return api;
  })();
