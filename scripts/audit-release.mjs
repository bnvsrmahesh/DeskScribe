import {createReadStream} from "node:fs"
import {readdir} from "node:fs/promises"
import {join} from "node:path"
import {hostname,userInfo} from "node:os"
const names=[userInfo().username,hostname(),process.env.USERPROFILE].filter(s=>s&&s.length>=4)
const markers=names.flatMap(value=>[value,value.toLowerCase(),value.toUpperCase()]).flatMap(s=>["utf8","utf16le"].map(e=>Buffer.from(s,e)))
let count=0
async function scan(file){
 let carry=Buffer.alloc(0)
 for await(const chunk of createReadStream(file,{highWaterMark:1024*1024})){
  const data=Buffer.concat([carry,chunk])
  if(markers.some(m=>data.includes(m))) throw Error("Local identity found. Release blocked. Match withheld.")
  carry=data.subarray(-1024)
 }
 count++
}
async function visit(root){
 for(const item of await readdir(root,{withFileTypes:true})){
  const path=join(root,item.name)
  if(item.isDirectory())await visit(path)
  else if(item.isFile()&&/\.(dll|exe|bmp|html|css|js)$/i.test(item.name)) await scan(path)
  else throw Error("Unexpected artifact. Review package manifest.")
 }
}
if(process.argv.length<3) throw Error("Supply release directories")
for(const root of process.argv.slice(2))await visit(root)
console.log("No local account, profile or host markers in "+count+" files")

