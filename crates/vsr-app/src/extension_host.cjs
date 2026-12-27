// Trusted CommonJS extensions only. This process has the user's permissions.
const Module = require('node:module');
const path = require('node:path');
const {pathToFileURL} = require('node:url');
const send = process.stdout.write.bind(process.stdout);
process.stdout.write = process.stderr.write.bind(process.stderr);
const commands = new Map(), subscriptions = [];
let extension, messages, editor, edited, titles;
class Position {
  constructor(line, character) { Object.assign(this,{line,character}); }
}
class Range {
  constructor(a,b,c,d) {
    this.start = typeof a === 'number' ? new Position(a,b) : a;
    this.end = typeof a === 'number' ? new Position(c,d) : b;
  }
}
class Selection extends Range {
  constructor(anchor,active) {
    const forward = anchor.line < active.line || (anchor.line===active.line && anchor.character<=active.character);
    super(forward ? anchor : active, forward ? active : anchor);
    Object.assign(this,{anchor,active,isEmpty:anchor.line===active.line && anchor.character===active.character});
  }
}
const Uri = {file:fsPath=>({fsPath,scheme:'file',path:fsPath,toString:()=>pathToFileURL(fsPath).href})};
const notify = async text => {messages.push(String(text).slice(0,4096));};
const api = {
  Position,Range,Selection,Uri,
  window:{get activeTextEditor(){return editor;},showInformationMessage:notify,showWarningMessage:notify,showErrorMessage:notify},
  workspace:{},
  commands:{
    registerCommand(id,fn,receiver){
      if(typeof id!=='string'||typeof fn!=='function'||commands.has(id)) throw Error('Invalid or duplicate command');
      commands.set(id,fn.bind(receiver));
      return {dispose:()=>commands.delete(id)};
    },
    async executeCommand(id,...args){
      if(!commands.has(id)) throw Error('Unknown extension command '+id);
      return commands.get(id)(...args);
    },
    async getCommands(){return [...commands.keys()];}
  }
};
const load = Module._load;
Module._load = function(id,...args){return id==='vscode'?api:load.call(this,id,...args);};
function snapshot(doc){
  if(!doc) return;
  const text=doc.text, lines=text.split('\n'), offsets=[0];
  for(let i=0;i<lines.length-1;i++) offsets.push(offsets[i]+lines[i].length+1);
  function offsetAt(p){
    if(!Number.isInteger(p.line)||!Number.isInteger(p.character)||p.line<0||p.line>=lines.length||p.character<0) throw Error('Invalid position');
    return offsets[p.line]+Math.min(p.character,lines[p.line].replace(/\r$/,'').length);
  }
  function positionAt(n){
    n=Math.max(0,Math.min(text.length,n));
    const line=offsets.findLastIndex(x=>x<=n);
    return new Position(line,n-offsets[line]);
  }
  const pos=i=>positionAt(Array.from(text).slice(0,i).join('').length);
  const selection=new Selection(pos(doc.anchor),pos(doc.head));
  return {selection,selections:[selection],document:{
    fileName:doc.path||'',uri:doc.path?Uri.file(doc.path):undefined,isUntitled:!doc.path,
    languageId:doc.language,version:doc.version,lineCount:lines.length,offsetAt,positionAt,
    getText:r=>r?text.slice(offsetAt(r.start),offsetAt(r.end)):text
  },async edit(fn){
    if(edited!==undefined) throw Error('Only one edit transaction per command is supported');
    const edits=[];
    const replace=(range,str)=>edits.push([offsetAt(range.start),offsetAt(range.end),String(str)]);
    fn({replace,delete:r=>replace(r,''),insert:(p,s)=>replace(new Range(p,p),s)});
    let end=text.length,result=text;
    for(const [a,b,s] of edits.sort((x,y)=>y[0]-x[0])){
      if(b>end||a>b) throw Error('Overlapping edits');
      result=result.slice(0,a)+s+result.slice(b); end=a;
    }
    edited=result; return true;
  }};
}
async function handle(request){
  messages=[]; edited=undefined; editor=snapshot(request.doc);
  api.workspace.workspaceFolders=request.folders?.length ? request.folders.map(([file,name],index)=>({uri:Uri.file(file), name, index})) : undefined;
  if(!extension){
    const folder=path.dirname(request.manifest),pkg=require(request.manifest);
    titles=new Map((pkg.contributes?.commands||[]).map(c=>[c.command,c.title]));
    extension=require(request.entry);
    await extension.activate({subscriptions,extensionPath:folder,extensionUri:Uri.file(folder),asAbsolutePath:p=>path.resolve(folder,p)});
  }else await api.commands.executeCommand(request.command);
  return {messages,edited,commands:[...commands.keys()].map(id=>[id,String(titles.get(id)||id)])};
}
(async()=>{
  for await (const line of require('node:readline').createInterface({input:process.stdin})){
    try {send(JSON.stringify(await handle(JSON.parse(line)))+'\n');}
    catch(e){send(JSON.stringify({error:String(e)})+'\n');}
  }
  await extension?.deactivate?.();
  for(const item of subscriptions.reverse()) item.dispose?.();
})()
