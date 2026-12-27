// HD Audio。出力ピンからミキサーをたどり、アナログ DAC を選ぶ。
function hda(d,io) {
    if (d.class !== 0x040300) return false;
    const GET_PARAMETER = 0xF00 << 8;
    const GET_CONNECTIONS = 0xF02 << 8;
    const GET_PIN_CONFIG = 0xF1C << 8;
    const GET_PIN_SENSE = 0xF09 << 8;
    const GET_SUBSYSTEM = 0xF20 << 8;
    const SET_CONNECTION = 0x701 << 8;
    const SET_PIN_SENSE = 0x709 << 8;
    const SET_GPIO_DATA = 0x715 << 8;
    const SET_GPIO_MASK = 0x716 << 8;
    const SET_GPIO_DIRECTION = 0x717 << 8;
    const SET_POWER = 0x705 << 8;
    const SET_STREAM = 0x706 << 8;
    const SET_PIN = 0x707 << 8;
    const SET_EAPD = 0x70C << 8;
    const SET_FORMAT = 0x2 << 16;
    const SET_AMP = 0x3 << 16;
    const GET_POWER = 0xF05 << 8;
    const GET_STREAM = 0xF06 << 8;
    const GET_GPIO_DATA = 0xF15 << 8;
    const GET_PROCESSING = 0xF03 << 8;
    const VENDOR_ID = 0x00;
    const REVISION_ID = 0x02;
    const NODE_COUNT = 0x04;
    const FUNCTION_TYPE = 0x05;
    const WIDGET_CAPS = 0x09;
    const PIN_CAPS = 0x0C;
    const IN_AMP_CAPS = 0x0D;
    const CONNECTION_COUNT = 0x0E;
    const GPIO_COUNT = 0x11;
    const OUT_AMP_CAPS = 0x12;
    const KIND_DAC = 0;
    const KIND_MIXER = 2;
    const KIND_PIN = 4;
    const HAS_IN_AMP = 1 << 1;
    const HAS_OUT_AMP = 1 << 2;
    const OWN_AMP_CAPS = 1 << 3;
    const HAS_CONNECTIONS = 1 << 8;
    const DIGITAL = 1 << 9;
    const POWER_CONTROL = 1 << 10;
    const PROCESSING = 1 << 6;
    const PIN_SENSE_TRIGGER = 1 << 1;
    const PIN_CAN_SENSE = 1 << 2;
    const PIN_CAN_HEADPHONE = 1 << 3;
    const PIN_CAN_OUTPUT = 1 << 4;
    const PIN_HAS_EAPD = 1 << 16;
    const PIN_HEADPHONE = 1 << 7;
    const PIN_OUTPUT = 1 << 6;
    const AMP_OUT = 1 << 15;
    const AMP_IN = 1 << 14;
    const AMP_BOTH = 0b11 << 12;
    const AMP_MUTE = 1 << 7;
    const AMP_STEPS = 0x7F << 8;
    const MAX_DEPTH = 5;
    const MAX_AMPS = 8;
    const POWER_WAIT_MS = 300;
    const board=io(0,d.index,0x2c);
    const caps=io(60,d.index,+(d.vendor===0x8086));
    if (caps<0 || !(caps>>>12)) return false;
    const stream=0x80+((caps>>>8)&15)*0x20;
    for (const run of [0,1]) {
        if (io(68,0,run)!==0 || io(67,1000)!==0) return false;
    }
    const codecs=io(69);
    if (codecs<=0) return false;
    const command=(node,verb)=>{
        const value=io(62,node,verb);
        if (value<0) throw Error("codec did not answer");
        return value;
    };
    const param=(node,id)=>command(node,GET_PARAMETER | id);
    function children(node) {
        const value=param(node,NODE_COUNT);
        const first=(value>>>16)&255;
        return Array.from({length:Math.min(value&255,256-first)},(_,i)=>first+i);
    }
    const kind = caps => (caps>>>20)&15;
    const amps=new Map();
    let speaker,headphone;
    const format=()=>speaker?0x4013:0x11;
    function amp(group,n,caps,side,mute) {
        const out=side&AMP_OUT;
        if (!(caps & (out?HAS_OUT_AMP:HAS_IN_AMP))) return null;
        const steps=param(caps&OWN_AMP_CAPS?n:group,out?OUT_AMP_CAPS:IN_AMP_CAPS);
        command(n,SET_AMP | side | AMP_BOTH | (mute?AMP_MUTE:steps&127));
        return steps;
    }
    function route(group,n,path) {
        if (path.includes(n) || path.length>MAX_DEPTH) return null;
        const caps=param(n,WIDGET_CAPS), type=kind(caps);
        command(n,SET_POWER);
        let dac=null;
        if (type===KIND_DAC) {
            if (caps&DIGITAL) return null;
            command(n,SET_FORMAT|format());
            command(n,SET_STREAM|16);
            dac=n;
        } else {
            if (!(caps&HAS_CONNECTIONS)) return null;
            const count=param(n,CONNECTION_COUNT);
            if (count>=128) return null;
            let used=0;
            for (;used<count;used++) {
                const next=(command(n,GET_CONNECTIONS|(used&~3))>>>((used%4)*8))&255;
                if (next&128) continue;
                dac=route(group,next,[...path,n]);
                if (dac!==null) break;
            }
            if (dac===null) return null;
            if (type===KIND_MIXER) {
                for(let i=0;i<count;i++) amp(group,n,caps,AMP_IN|(i<<8),i!==used);
            } else {
                if(count>1) command(n,SET_CONNECTION|used);
                if(type!==KIND_PIN) amp(group,n,caps,AMP_IN|(used<<8),false);
            }
        }
        let steps=amp(group,n,caps,AMP_OUT,false);
        if (steps!==null && (type===KIND_PIN || type===KIND_DAC) &&
            !amps.has(n) && amps.size<MAX_AMPS) {
            if (type===KIND_PIN && (amps.get(dac)&AMP_STEPS)) steps&=~AMP_STEPS;
            amps.set(n,steps);
        }
        return dac;
    }
    function groupOutputs(group,id) {
        command(group,SET_POWER);
        for(let i=0;i<10;i++) io(67,1000);
        const sub=command(group,GET_SUBSYSTEM);
        const special=id===0x10134208 && (sub>>>16===0x106b || (board&65535)===0x106b);
        const pins=[], power=[group], dacs=new Set();
        for (const n of children(group)) {
            const caps=param(n,WIDGET_CAPS);
            if (caps&POWER_CONTROL) {command(n,SET_POWER);power.push(n);}
            if(kind(caps)===KIND_PIN) pins.push(n);
        }
        for(let ms=0;ms<POWER_WAIT_MS;ms++) {
            if (!power.some(n=>command(n,GET_POWER)&0xf0)) break;
            io(67,1000);
        }
        if (special) {
            for (const n of pins) {
                if (!(param(n,WIDGET_CAPS)&DIGITAL) || !(param(n,PIN_CAPS)&PIN_CAN_OUTPUT)) continue;
                const config=command(n,GET_PIN_CONFIG);
                if (config>>>30!==2 || ((config>>>20)&15)!==1) continue;
                const dac=command(n,GET_CONNECTIONS)&255, caps=param(dac,WIDGET_CAPS);
                if (kind(caps)===KIND_DAC && caps&DIGITAL) {
                    speaker={group,pin:n,dac};break;
                }
            }
        }
        for(const configured of [true,false]) {
            for (const pin of pins) {
                const caps=param(pin,WIDGET_CAPS), pc=param(pin,PIN_CAPS);
                if (caps&DIGITAL || !(pc&PIN_CAN_OUTPUT)) continue;
                const config=command(pin,GET_PIN_CONFIG);
                if(configured && (config>>>30===1 || ((config>>>20)&15)>2)) continue;
                const dac=route(group,pin,[]);
                if (dac===null) continue;
                command(pin,SET_PIN | PIN_OUTPUT | (pc&PIN_CAN_HEADPHONE?PIN_HEADPHONE:0));
                if(pc&PIN_HAS_EAPD) command(pin,SET_EAPD|2);
                if (pc&PIN_CAN_SENSE && config>>>30===0 && pc&PIN_SENSE_TRIGGER) {
                    command(pin,SET_PIN_SENSE);io(67,1000);
                }
                dacs.add(dac);
                if (speaker) headphone={pin,dac};
            }
            if (speaker || dacs.size) break;
        }
        if (!speaker && dacs.size && special) {
            for(const verb of [SET_GPIO_MASK,SET_GPIO_DIRECTION,SET_GPIO_DATA]) command(group,verb|3);
        }
        for(const dac of dacs) {
            if (((command(dac,GET_STREAM)>>>4)&15)!==1) {
                command(dac,SET_FORMAT|format());command(dac,SET_STREAM|16);
            }
        }
        return speaker!==null || dacs.size>0;
    }

    // CS4208 の 4ch 出力。ジャックの状態ごとに実行するコマンドを登録する。
    function digital() {
        for(const [index,value] of [[0x33,1],[0x34,0x1c01]]) {
            command(0x24,0x70301);command(0x24,0x50000|index);command(0x24,0x40000|value);
        }
        const {pin,dac,group}=speaker;
        function emit(side,n,...verbs) {
            for (const v of verbs) if(io(64,side,n,v)!==0) throw Error("invalid output sequence");
        }
        if (headphone) {
            emit(0,headphone.dac,SET_STREAM,SET_POWER|3);
            emit(0,headphone.pin,SET_PIN|192);
        }
        emit(0,dac,SET_POWER,0x70d00,SET_FORMAT|format(),0x70d01,0x70e01,0x70d11,SET_STREAM|16);
        emit(0,0x24,0x70301);
        emit(0,dac,SET_POWER|3,0x70d10,0x7f003,SET_POWER,0x70d11,SET_STREAM|16,0x72d03);
        emit(0,pin,SET_CONNECTION,SET_PIN|64);
        emit(0,group,SET_GPIO_DIRECTION|0x31,SET_GPIO_DATA|1,SET_GPIO_MASK|0x37);
        if(headphone) {
            emit(1,group,SET_GPIO_DIRECTION|1,SET_GPIO_DATA,SET_GPIO_MASK|1);
            emit(1,pin,SET_PIN);
            emit(1,dac,SET_STREAM,0x70d00,SET_POWER|3);
            emit(1,headphone.dac,SET_POWER,SET_FORMAT|format(),SET_STREAM|16);
            emit(1,headphone.pin,SET_PIN|192);
        }
    }
    function name(id) {
        const makers=new Map([[0x10ec,"Realtek ALC"],[0x14f1,"Conexant "],[0x111d,"IDT "],
            [0x8384,"IDT "],[0x11d4,"Analog Devices "],[0x1013,"Cirrus Logic CS"],
            [0x1106,"VIA "],[0x8086,"Intel "],[0x1af4,"QEMU "]]);
        const hex=n=>n.toString(16).toUpperCase().padStart(4,"0");
        const vendor=id>>>16;
        return (makers.get(vendor)??(hex(vendor)+":"))+
            (vendor===0x10ec?(id&65535).toString(16).toUpperCase():hex(id&65535));
    }
    for (let codec=0;codec<15;codec++) {
        if (!(codecs&(1<<codec))) continue;
        io(61,codec);
        amps.clear();speaker=null;headphone=null;
        try {
            const id=param(0,VENDOR_ID);
            let connected=false;
            for(const group of children(0)) {
                if ((param(group,FUNCTION_TYPE)&255)===1 && groupOutputs(group,id)) connected=true;
            }
            if(!connected) continue;
            if(speaker) digital();
            // 1段は 3 dB。最終行は消音。固定ゲインの端子では減衰させない。
            for(const [nid,steps] of amps) {
                const unit=((steps>>>16)&127)+1;
                for(let row=0;row<=32;row++) {
                    const down=steps&AMP_STEPS?Math.floor(row*12/unit):0;
                    const gain=row===32?AMP_MUTE:Math.max(0,(steps&127)-down);
                    if(io(63,nid,row,SET_AMP|AMP_OUT|AMP_BOTH|gain)!==0) throw Error("amp");
                }
            }
            const label=name(id);
            for(let i=0;i<label.length;i++) io(65,i,label.charCodeAt(i));
            if(io(68,stream,1)!==0 || io(68,stream,0)!==0) continue;
            if(io(66,+!!speaker,headphone?.pin??256,format(),1)===0) return true;
        } catch (error) {
            // 応答のないコーデックを飛ばし、次のアドレスを試す。
            continue;
        }
    }
    return false;
}
