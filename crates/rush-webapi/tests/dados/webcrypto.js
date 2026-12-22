// Casos do WebCrypto (as chaves são só de teste). O esperado, em
// `webcrypto.txt`, é a resposta do Edge à mesma página.
const S=crypto.subtle,T=s=>new TextEncoder().encode(s),H=b=>[...new Uint8Array(b)].map(x=>x.toString(16).padStart(2,'0')).join('');
const B=(n,f=0)=>new Uint8Array(n).map((_,i)=>i+f);
const R=[];
async function t(name,f){let r;try{r=await f()}catch(e){r=e instanceof DOMException?'!'+e.name:'!'+e.constructor.name}R.push('#'+name+'\n    => '+(typeof r==='string'?r:JSON.stringify(r)))}
const K=k=>k instanceof CryptoKey?{t:k.type,e:k.extractable,a:alg(k.algorithm),u:k.usages.join()}:{pub:K(k.publicKey),priv:K(k.privateKey)};
const alg=a=>Object.keys(a).sort().map(k=>k+':'+(a[k] instanceof Uint8Array?'u8['+a[k]+']':typeof a[k]==='object'?'{'+alg(a[k])+'}':a[k])).join(' ');
const J=o=>JSON.stringify(Object.keys(o).sort().map(k=>[k,o[k]]));
const EC={kty:'EC',crv:'P-256',x:'MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4',y:'4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM',d:'870MB6gfuTJ4HtUnUvYMyJpr5eUZNP4Bk43bVdj3eAE'};
const RSA={kty:'RSA',e:'AQAB',n:'mZFt8YiH6oxpQ3jdVdRgWHFSQav5Ae-tTWCF2kq-5kuaAh4-jNJyLMlU99tWKnvw_BwG3CcOmaHEcYuoqJDIKxu8h1yu-0RsBTlL5X8CBMQul65KpoJDLwToiwZaA3k3JlQuGj-dmllXulZpngE4xqpEUw3-6RIEMgGah7c0uXcsQK76B15HDUN1XreRQxPmtNsbk-e3uELkRaiylbJS8KO3IpKzTkV-kz6HVo1cWQjFhF2IUUUcVTAWDpOT361PXx-1tE8BXM655LoVrsfTFozloI_VO9I2gJ-UluUQfTTOY8ds2w5RCZ_yeZ6BbZDKkEhQncz4i7ipZtj0WZX49Q',d:'aq9OmuKH0dkT88zOryboe-jWBUuMpNy2H7AzrTAKKQFSj7AlMj2tFhIUVlBpLwCFrQ9ncKAtk2t_hoZIeDqE5PXS5pLr-SFSjdp9MIUoiNklqThrIfwS4mJdjt-tvwYB2z3V_WQ-gBEbUhdgLmWY5OM6rhxl_9MFWRwmF6yeE010zVLBqytlXTdjUYmvIE7VRE-PKNpWIa9X0UAKC-Nqq69F3ShT2CjKDOgFxo4fwyoZK8ZRFA6JnZqQEfXftkajM36mMVVw19kwqRhGyz2E5Fmyld3REtUfZVcJFHXHDypZ390KZn6MHwaLRVOr--HVFOLUuK5M2X72hOI24wcmjQ',p:'yIsgK54GNnJhJUXfAI2cym9gskQjMDIXqhsBiqBa4Dn4CcClgp4H_bi3yh4_JONjrmRtHwg86dWBSj6uyCg8hysUPYCfl06LVzT-YOQ0n5uagcXlFUxhPlmx4V0IuU0QwMvW6eQ9e7dT51jSvkgp8jkAzukL_4N6OiDP8ti2zas',q:'xAjSlVzzdXrkSgILp-RDlHgOX1h_QbeP-TnGAER60WO3ySJaq-i9dzIEOvhrgnRnLQgoV4yE1uiJG8EEIieloMI5N-N2GDVxULEiN0bH2ibX7IefKsmDtASjaNEdU2vNTIF1xp1Rbyy16F5mSTrKt5-d9CHxUIYiMmnR8uTfc98',dp:'P6RXO0BU_GZkCe4YjRZj0aJy71_MQvlCpUsYvCOTc2EyI_YtEDySkKRUPyJGK7C165wXPSfiHNsSwrsNwJt0SfkT3Ui6XMwiUDSTHbCOOrCo4dIplw68NYtFdh2OLTAVxvlpZKR4FpDhYaPAjX5dQW9xoDg5BId2_Id5NrormS0',dq:'Bw2iNgmQIOv5BsioDrRh0he3vKp8earXHUp820mbeaky1aPMy16mYoGEMXL6u0jg5Xfjq7K8nNblCACb23a9uNkEIgSnHRvfJd4Zsw9y5WB8aGBA09NIT9PS5VSQz42TZ2tJB4plgbCEIwYye_QHky_FCSGngxQwasvv5-NgPtU',qi:'f29hBLzM9YIVmZQYnF8Fgrd8usmZupHs2TN77I4ftvsKmyoGSk4g5_AnWNB2wozl5AgzEreAgttm8lCbUoM7f0g9Fe_2Mb9o0EIFOhwrHlPoUrMRXx_r4xAIZi0xA_K0RLadi7pY9eFv2Ciwap-BDfQn_dDsy8obbsm6YEd3sSA'};
(async()=>{
 const iv=B(16),msg=T('uma mensagem qualquer, com acento: ção');
 const ak=await S.importKey('raw',B(16,1),'aes-cbc',true,['encrypt','decrypt']);
 await t('chave aes',()=>K(ak));
 await t('cbc',async()=>H(await S.encrypt({name:'AES-CBC',iv},ak,msg)));
 await t('cbc volta',async()=>new TextDecoder().decode(await S.decrypt({name:'AES-CBC',iv},ak,await S.encrypt({name:'AES-CBC',iv},ak,msg))));
 await t('cbc iv curto',()=>S.encrypt({name:'AES-CBC',iv:B(12)},ak,msg));
 await t('cbc sem iv',()=>S.encrypt({name:'AES-CBC'},ak,msg));
 await t('cbc lixo',()=>S.decrypt({name:'AES-CBC',iv},ak,B(20)));
 await t('nome trocado',()=>S.encrypt({name:'AES-GCM',iv},ak,msg));
 for(const n of [16,32])for(const L of [32,64,128]){const k=await S.importKey('raw',B(n),'AES-CTR',false,['encrypt']);await t('ctr '+n+' '+L,async()=>H(await S.encrypt({name:'AES-CTR',counter:new Uint8Array(16).fill(255),length:L},k,msg)))}
 const gk=await S.importKey('raw',B(32),{name:'AES-GCM'},false,['encrypt','decrypt','wrapKey','unwrapKey']);
 for(const n of [12,16,8,1])for(const L of [128,96,32,64])await t('gcm iv '+n+' tag '+L,async()=>H(await S.encrypt({name:'AES-GCM',iv:B(n),tagLength:L,additionalData:B(5)},gk,msg)));
 await t('gcm vazio',async()=>H(await S.encrypt({name:'AES-GCM',iv:B(12)},gk,B(0))));
 await t('gcm iv vazio',()=>S.encrypt({name:'AES-GCM',iv:B(0)},gk,msg));
 await t('gcm tag 100',()=>S.encrypt({name:'AES-GCM',iv:B(12),tagLength:100},gk,msg));
 await t('gcm mexido',async()=>{const c=new Uint8Array(await S.encrypt({name:'AES-GCM',iv:B(12)},gk,msg));c[0]^=1;return S.decrypt({name:'AES-GCM',iv:B(12)},gk,c)});
 await t('gcm não exportável',()=>S.exportKey('raw',gk));
 await t('aes 20 bytes',()=>S.importKey('raw',B(20),'AES-CBC',true,['encrypt']));
 await t('aes sem usos',()=>S.importKey('raw',B(16),'AES-CBC',true,[]));
 await t('aes uso errado',()=>S.importKey('raw',B(16),'AES-CBC',true,['sign']));
 await t('uso inválido',()=>S.importKey('raw',B(16),'AES-CBC',true,['voar']));
 await t('formato inválido',()=>S.importKey('x',B(16),'AES-CBC',true,['encrypt']));
 await t('spki em aes',()=>S.importKey('spki',B(16),'AES-CBC',true,['encrypt']));
 await t('nome desconhecido',()=>S.importKey('raw',B(16),'FOO',true,['encrypt']));
 await t('aes jwk',async()=>J(await S.exportKey('jwk',ak)));
 await t('aes jwk volta',async()=>K(await S.importKey('jwk',{kty:'oct',k:'AQIDBAUGBwgJCgsMDQ4PEA',alg:'A128GCM',ext:true},'AES-GCM',true,['decrypt','encrypt'])));
 await t('aes jwk alg errado',()=>S.importKey('jwk',{kty:'oct',k:'AQIDBAUGBwgJCgsMDQ4PEA',alg:'A256GCM'},'AES-GCM',true,['encrypt']));
 await t('aes jwk ext',()=>S.importKey('jwk',{kty:'oct',k:'AQIDBAUGBwgJCgsMDQ4PEA',ext:false},'AES-GCM',true,['encrypt']));
 await t('aes jwk ops',()=>S.importKey('jwk',{kty:'oct',k:'AQIDBAUGBwgJCgsMDQ4PEA',key_ops:['decrypt']},'AES-GCM',true,['encrypt']));
 await t('jwk com bytes',()=>S.importKey('jwk',B(4),'AES-GCM',true,['encrypt']));
 await t('gera aes',async()=>K(await S.generateKey({name:'AES-GCM',length:256},true,['encrypt','decrypt'])));
 await t('gera aes 100',()=>S.generateKey({name:'AES-GCM',length:100},true,['encrypt']));
 const kw=await S.importKey('raw',B(16),'AES-KW',false,['wrapKey','unwrapKey']);
 await t('kw',async()=>H(await S.wrapKey('raw',ak,kw,'AES-KW')));
 await t('kw volta',async()=>K(await S.unwrapKey('raw',await S.wrapKey('raw',ak,kw,'AES-KW'),kw,'AES-KW','AES-CBC',true,['encrypt'])));
 await t('kw errado',async()=>S.unwrapKey('raw',B(24),kw,'AES-KW','AES-CBC',true,['encrypt']));
 await t('kw cifra',()=>S.encrypt('AES-KW',kw,B(16)));
 await t('gcm embrulha jwk',async()=>{const w=await S.wrapKey('jwk',ak,gk,{name:'AES-GCM',iv:B(12)});return K(await S.unwrapKey('jwk',w,gk,{name:'AES-GCM',iv:B(12)},'AES-CBC',true,['encrypt']))});
 for(const h of ['SHA-1','SHA-256','SHA-384','SHA-512']){const k=await S.importKey('raw',T('segredo'),{name:'HMAC',hash:h},true,['sign','verify']);await t('hmac '+h,async()=>H(await S.sign('HMAC',k,msg)));await t('hmac jwk '+h,async()=>J(await S.exportKey('jwk',k)));await t('gera hmac '+h,async()=>K(await S.generateKey({name:'HMAC',hash:h},true,['verify','sign'])));await t('resumo '+h,async()=>H(await S.digest({name:h.toLowerCase()},msg)))}
 await t('hmac vazio',()=>S.importKey('raw',B(0),{name:'HMAC',hash:'SHA-1'},true,['sign']));
 await t('hmac bits',async()=>{const k=await S.importKey('raw',new Uint8Array([255,255]),{name:'HMAC',hash:'SHA-1',length:12},true,['sign']);return [K(k),H(await S.exportKey('raw',k))]});
 await t('hmac bits demais',()=>S.importKey('raw',B(2),{name:'HMAC',hash:'SHA-1',length:20},true,['sign']));
 await t('hmac sem hash',()=>S.importKey('raw',B(2),{name:'HMAC'},true,['sign']));
 await t('hmac hash errado',()=>S.importKey('raw',B(2),{name:'HMAC',hash:'MD5'},true,['sign']));
 await t('resumo md5',()=>S.digest('MD5',msg));
 await t('resumo de texto',()=>S.digest('SHA-1','abc'));
 // curvas
 const ep=await S.importKey('jwk',EC,{name:'ECDSA',namedCurve:'P-256'},true,['sign']),{d,...EPUB}=EC,eu=await S.importKey('jwk',EPUB,{name:'ECDSA',namedCurve:'P-256'},true,['verify']);
 await t('ec priv',()=>K(ep)); await t('ec pub',()=>K(eu));
 await t('ec jwk',async()=>J(await S.exportKey('jwk',ep)));
 await t('ec pkcs8',async()=>H(await S.exportKey('pkcs8',ep)));
 await t('ec spki',async()=>H(await S.exportKey('spki',eu)));
 await t('ec raw',async()=>H(await S.exportKey('raw',eu)));
 await t('ec raw da privada',()=>S.exportKey('raw',ep));
 await t('ec spki da privada',()=>S.exportKey('spki',ep));
 await t('ec pkcs8 volta',async()=>J(await S.exportKey('jwk',await S.importKey('pkcs8',await S.exportKey('pkcs8',ep),{name:'ECDSA',namedCurve:'P-256'},true,['sign']))));
 await t('ec assina',async()=>{const s=await S.sign({name:'ECDSA',hash:'SHA-256'},ep,msg);return [s.byteLength,await S.verify({name:'ECDSA',hash:'SHA-256'},eu,s,msg),await S.verify({name:'ECDSA',hash:'SHA-384'},eu,s,msg),await S.verify({name:'ECDSA',hash:'SHA-256'},eu,s.slice(1),msg)]});
 await t('jws es256',()=>S.verify({name:'ECDSA',hash:'SHA-256'},eu,Uint8Array.from(atob('5DE3qkYIWfUfdLrRzQvYGfrPzyXyEpEqpWVnHgLfXhQ3LhHCjyRBG1vMfcMLcGJDe-Cj'.replace(/-/g,'+')),c=>c.charCodeAt(0)),msg));
 await t('ec fora da curva',()=>S.importKey('jwk',{...EPUB,y:EPUB.x},{name:'ECDSA',namedCurve:'P-256'},true,['verify']));
 await t('ec curva trocada',()=>S.importKey('jwk',EPUB,{name:'ECDSA',namedCurve:'P-384'},true,['verify']));
 await t('ec curva inexistente',()=>S.importKey('jwk',EPUB,{name:'ECDSA',namedCurve:'P-1'},true,['verify']));
 await t('ec d de outra',()=>S.importKey('jwk',{...EC,d:EC.x},{name:'ECDSA',namedCurve:'P-256'},true,['sign']));
 await t('ec privada sem uso',()=>S.importKey('jwk',EC,{name:'ECDSA',namedCurve:'P-256'},true,[]));
 await t('ec pública assina',()=>S.importKey('jwk',EPUB,{name:'ECDSA',namedCurve:'P-256'},true,['sign']));
 await t('ec alg errado',()=>S.importKey('jwk',{...EPUB,alg:'ES384'},{name:'ECDSA',namedCurve:'P-256'},true,['verify']));
 await t('ec use',()=>S.importKey('jwk',{...EPUB,use:'enc'},{name:'ECDSA',namedCurve:'P-256'},true,['verify']));
 await t('ec raw lixo',()=>S.importKey('raw',B(65),{name:'ECDSA',namedCurve:'P-256'},true,['verify']));
 for(const c of ['P-256','P-384','P-521']){
  await t('gera ecdsa '+c,async()=>K(await S.generateKey({name:'ECDSA',namedCurve:c},false,['sign','verify'])));
  await t('ecdh '+c,async()=>{const a=await S.generateKey({name:'ECDH',namedCurve:c},true,['deriveBits','deriveKey']),b=await S.generateKey({name:'ECDH',namedCurve:c},true,['deriveBits']);const x=await S.deriveBits({name:'ECDH',public:b.publicKey},a.privateKey,null),y=await S.deriveBits({name:'ECDH',public:a.publicKey},b.privateKey,x.byteLength*8);return [x.byteLength,H(x)===H(y),K(a),(await S.exportKey('raw',a.publicKey)).byteLength,(await S.exportKey('spki',a.publicKey)).byteLength,(await S.exportKey('pkcs8',a.privateKey)).byteLength]});
 }
 const h1=await S.importKey('jwk',EC,{name:'ECDH',namedCurve:'P-256'},false,['deriveBits','deriveKey']),h2=await S.importKey('jwk',EPUB,{name:'ECDH',namedCurve:'P-256'},false,[]);
 await t('ecdh fixo',async()=>H(await S.deriveBits({name:'ECDH',public:h2},h1,256)));
 await t('ecdh 100 bits',async()=>H(await S.deriveBits({name:'ECDH',public:h2},h1,100)));
 await t('ecdh demais',()=>S.deriveBits({name:'ECDH',public:h2},h1,264));
 await t('ecdh com privada',()=>S.deriveBits({name:'ECDH',public:h1},h1,256));
 await t('ecdh chave aes',async()=>K(await S.deriveKey({name:'ECDH',public:h2},h1,{name:'AES-GCM',length:256},false,['encrypt'])));
 await t('ecdh chave hmac',async()=>K(await S.deriveKey({name:'ECDH',public:h2},h1,{name:'HMAC',hash:'SHA-256',length:256},true,['sign'])));
 await t('ecdh chave hkdf',async()=>K(await S.deriveKey({name:'ECDH',public:h2},h1,'HKDF',false,['deriveBits'])));
 await t('x25519',async()=>{const a=await S.generateKey('X25519',true,['deriveBits']),b=await S.generateKey({name:'X25519'},true,['deriveBits']);const x=await S.deriveBits({name:'X25519',public:b.publicKey},a.privateKey,256),y=await S.deriveBits({name:'X25519',public:a.publicKey},b.privateKey,256),j=await S.exportKey('jwk',a.privateKey);return [H(x)===H(y),K(a),Object.keys(j).sort().join(),j.kty,j.crv,(await S.exportKey('spki',a.publicKey)).byteLength,(await S.exportKey('pkcs8',a.privateKey)).byteLength]});
 await t('x25519 fixo',async()=>{const p=await S.importKey('pkcs8',new Uint8Array([48,46,2,1,0,48,5,6,3,43,101,110,4,34,4,32,...B(32,7)]),'X25519',true,['deriveBits']),u=await S.importKey('raw',B(32,9),'X25519',true,[]);return [J(await S.exportKey('jwk',p)),H(await S.deriveBits({name:'X25519',public:u},p,256))]});
 // RSA
 const rj=(n,h,p,u)=>S.importKey('jwk',p?RSA:{kty:RSA.kty,n:RSA.n,e:RSA.e},{name:n,hash:h},true,u);
 const r1=await rj('RSASSA-PKCS1-v1_5','SHA-256',1,['sign']),r1u=await rj('RSASSA-PKCS1-v1_5','SHA-256',0,['verify']);
 await t('rsa priv',()=>K(r1)); await t('rsa pub',()=>K(r1u));
 await t('rs256',async()=>H(await S.sign('RSASSA-PKCS1-v1_5',r1,msg)));
 await t('rs256 confere',async()=>{const s=await S.sign('RSASSA-PKCS1-v1_5',r1,msg);return [await S.verify('RSASSA-PKCS1-v1_5',r1u,s,msg),await S.verify('RSASSA-PKCS1-v1_5',r1u,s,B(3)),await S.verify('RSASSA-PKCS1-v1_5',r1u,B(3),msg)]});
 await t('rsa jwk',async()=>J(await S.exportKey('jwk',r1)));
 await t('rsa pkcs8',async()=>H(await S.digest('SHA-256',await S.exportKey('pkcs8',r1))));
 await t('rsa spki',async()=>H(await S.exportKey('spki',r1u)));
 await t('rsa pkcs8 volta',async()=>K(await S.importKey('pkcs8',await S.exportKey('pkcs8',r1),{name:'RSA-PSS',hash:'SHA-512'},false,['sign'])));
 await t('rsa raw',()=>S.exportKey('raw',r1u));
 for(const h of ['SHA-1','SHA-384']){const p=await rj('RSA-PSS',h,1,['sign']),u=await rj('RSA-PSS',h,0,['verify']);await t('pss '+h,async()=>{const s=await S.sign({name:'RSA-PSS',saltLength:20},p,msg);return [await S.verify({name:'RSA-PSS',saltLength:20},u,s,msg),await S.verify({name:'RSA-PSS',saltLength:21},u,s,msg)]});await t('pss sal 0 '+h,async()=>H(await S.sign({name:'RSA-PSS',saltLength:0},p,msg)).slice(0,40));await t('pss sem sal '+h,()=>S.sign('RSA-PSS',p,msg))}
 for(const h of ['SHA-1','SHA-256']){const p=await rj('RSA-OAEP',h,1,['decrypt','unwrapKey']),u=await rj('RSA-OAEP',h,0,['encrypt','wrapKey']);await t('oaep '+h,async()=>{const c=await S.encrypt({name:'RSA-OAEP',label:B(3)},u,T('oi'));return [c.byteLength,H(await S.decrypt({name:'RSA-OAEP',label:B(3)},p,c))]});await t('oaep rótulo '+h,async()=>S.decrypt('RSA-OAEP',p,await S.encrypt({name:'RSA-OAEP',label:B(3)},u,T('oi'))));await t('oaep grande '+h,()=>S.encrypt('RSA-OAEP',u,B(220)));await t('oaep embrulha '+h,async()=>K(await S.unwrapKey('raw',await S.wrapKey('raw',ak,u,'RSA-OAEP'),p,'RSA-OAEP','AES-GCM',true,['encrypt'])))}
 await t('rsa alg errado',()=>S.importKey('jwk',{...RSA,alg:'RS512'},{name:'RSASSA-PKCS1-v1_5',hash:'SHA-256'},true,['sign']));
 await t('rsa primos errados',()=>S.importKey('jwk',{...RSA,p:RSA.q},{name:'RSA-PSS',hash:'SHA-256'},true,['sign']));
 await t('rsa dp errado',()=>S.importKey('jwk',{...RSA,dp:RSA.dq},{name:'RSA-PSS',hash:'SHA-256'},true,['sign']));
 await t('rsa sem hash',()=>S.importKey('jwk',RSA,{name:'RSASSA-PKCS1-v1_5'},true,['sign']));
 await t('gera rsa',async()=>K(await S.generateKey({name:'RSA-OAEP',modulusLength:2048,publicExponent:new Uint8Array([1,0,1]),hash:'SHA-256'},false,['encrypt','decrypt','unwrapKey'])));
 await t('gera rsa sem usos',()=>S.generateKey({name:'RSA-OAEP',modulusLength:2048,publicExponent:new Uint8Array([1,0,1]),hash:'SHA-256'},false,['encrypt']));
 // derivação
 const pb=await S.importKey('raw',T('senha'),'PBKDF2',false,['deriveBits','deriveKey']),hk=await S.importKey('raw',T('ikm'),'HKDF',false,['deriveKey','deriveBits']);
 await t('chave pbkdf2',()=>K(pb));
 await t('pbkdf2',async()=>H(await S.deriveBits({name:'PBKDF2',hash:'SHA-256',salt:T('sal'),iterations:1000},pb,256)));
 await t('pbkdf2 aes',async()=>H(await S.exportKey('raw',await S.deriveKey({name:'PBKDF2',hash:'SHA-1',salt:T('sal'),iterations:2},pb,{name:'AES-CBC',length:128},true,['encrypt']))));
 await t('pbkdf2 hmac',async()=>K(await S.deriveKey({name:'PBKDF2',hash:'SHA-1',salt:T('sal'),iterations:2},pb,{name:'HMAC',hash:'SHA-256'},true,['sign'])));
 await t('pbkdf2 0',()=>S.deriveBits({name:'PBKDF2',hash:'SHA-256',salt:T('sal'),iterations:0},pb,256));
 await t('pbkdf2 nulo',()=>S.deriveBits({name:'PBKDF2',hash:'SHA-256',salt:T('sal'),iterations:1},pb,null));
 await t('pbkdf2 bits',()=>S.deriveBits({name:'PBKDF2',hash:'SHA-256',salt:T('sal'),iterations:1},pb,12));
 await t('pbkdf2 exportável',()=>S.importKey('raw',B(3),'PBKDF2',true,['deriveBits']));
 await t('hkdf',async()=>H(await S.deriveBits({name:'HKDF',hash:'SHA-512',salt:B(0),info:T('i')},hk,512)));
 await t('hkdf demais',()=>S.deriveBits({name:'HKDF',hash:'SHA-1',salt:B(0),info:B(0)},hk,160*256));
 await t('hkdf sem info',()=>S.deriveBits({name:'HKDF',hash:'SHA-1',salt:B(0)},hk,160));
 await t('construtor',()=>new CryptoKey());
 await t('clone',()=>K(structuredClone(ep)));
 await t('nomes',()=>[S+'',crypto+'',ep+'',S.encrypt.name,S.encrypt.length,S.importKey.length,S.unwrapKey.length,S.deriveBits.length,Object.keys(ep).length].join());
 window.res=R.join('\n');window.done=1;
})().catch(e=>{window.done=1;window.res=R.join('\n')+'\nERRO '+e+e.stack});
