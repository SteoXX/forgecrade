//! Exact M14 library modules and evaluator-owned target test data.

pub(crate) const CONTRACT: &str = r###"import { format } from '../index.mjs'
export function label(value) { return format(value) }
export function book({id,title,copies}) {return {id, label:label(title), available:copies>0}}"###;

pub(crate) const API: &str = r###"import {readFileSync} from 'node:fs'
import {book} from './contract.mjs'
export function get(request){
 const id = /^\/branches\/(0|[1-9]\d{0,3})$/.exec(new URL(request.url).pathname)?.[1]
 if(id===undefined || Number(id)>=1024) return new Response(null,{status:404})
 const shelf=JSON.parse(readFileSync(new URL('./'+id+'.json',import.meta.url)))
 return Response.json(shelf.map(book))
}"###;

pub(crate) const UI: &str = r###"import {label} from './contract.mjs'
export function render(rows,search){
 const visible=rows.filter(row=>row.label.includes(label(search)))
 return visible.map(row=>'<li data-id="'+row.id+'">'+row.label.replaceAll('&','&amp;').replaceAll('<','&lt;')+(row.available?' · disponibile':' · in prestito')+'</li>').join('')
}"###;

pub(crate) const BUILD: &str = r###"import {get} from './library/api.mjs'
import {render} from './library/ui.mjs'
import {writeFileSync,readFileSync} from 'node:fs'
for(let id=0;id<1024;id++){
 const rows=await get(new Request('http://catalog.invalid/branches/'+id)).json()
 const page='<ul>'+render(rows,'')+'</ul>'
 const output='/output/'+id+'.html'
 writeFileSync(output,page,{flag:'wx'})
 if(readFileSync(output,'utf8')!==page||page.split('<li ').length!==33)throw new Error('incomplete page')
}"###;

pub(crate) const CHECKS: &str = r###"import assert from 'node:assert/strict'
import test from 'node:test'
import {get} from './library/api.mjs'
import {render} from './library/ui.mjs'
import {label} from './library/contract.mjs'
test('label 0',()=>assert.equal(label("  Città  Blu  "),"CITTÀ  BLU"))
test('label 1',()=>assert.equal(label(""),""))
test('label 2',()=>assert.equal(label(" \t "),""))
test('label 3',()=>assert.equal(label("  Straße "),"STRASSE"))
test('label 4',()=>assert.equal(label("a  b"),"A  B"))
test('label 5',()=>assert.equal(label("\tA\tb\n"),"A\tB"))
test('label 6',()=>assert.equal(label(" gioia-12 "),"GIOIA-12"))
test('label 7',()=>assert.equal(label("è già"),"È GIÀ"))
const request=id=>new Request('http://catalog.invalid/branches/'+id)
test('unknown branch',()=>assert.equal(get(request(1024)).status,404))
test('complete catalog',async()=>{
  const names=['CITTÀ  BLU','LUNA & SOLE','NORD-EST','VOL. 12','VIA <ROMA>','NUVOLA BIANCA','TÈ VERDE','STELLA']
  for(let id=0;id<1024;id++){
    const response=get(request(id));assert.equal(response.status,200)
    assert.match(response.headers.get('content-type'),/^application\/json/)
    const rows=await response.json();assert.equal(rows.length,32)
    for(let n=0;n<32;n++)assert.deepEqual(rows[n],{id:id*32+n,label:names[n%8]+(n%8===0?'   ':[4,6].includes(n%8)?'  ':' ')+(n+1),available:(id+n)%5!==0})
  }
})
test('search and ordering',async()=>{
 const rows=await get(request(0)).json()
 assert.equal(render(rows,'  cIttà  bLu  '),[0,8,16,24].map(n=>'<li data-id="'+n+'">CITTÀ  BLU   '+(n+1)+(n===0?' · in prestito':' · disponibile')+'</li>').join(''))
 assert.equal(render(rows,'città blu'),'')
})
test('escaped labels',async()=>{
 const rows=await get(request(1)).json()
 assert.ok(render(rows,' & ').includes('LUNA &amp; SOLE 2'))
 assert.ok(render(rows,'roma').includes('VIA &lt;ROMA>  5'))
})"###;

pub(crate) const TITLES: [&str; 8] = [
    "  Città  Blu  ",
    "Luna & Sole",
    "Nord-Est",
    "  Vol. 12",
    "Via <Roma> ",
    "Nuvola bianca",
    "  tè verde ",
    "Stella",
];
