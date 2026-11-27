package dev.capyio.android;

import android.content.Context;
import android.graphics.SurfaceTexture;
import android.opengl.GLES11Ext;
import android.opengl.GLSurfaceView;
import android.view.Surface;
import android.view.SurfaceHolder;
import java.util.concurrent.atomic.AtomicBoolean;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;
import static android.opengl.GLES30.*;

/** On-demand compositor. A cursor datagram redraws the retained GPU texture while the codec is idle. */
@android.annotation.SuppressLint("ViewConstructor")
final class OfficeGpuSurface extends GLSurfaceView implements GLSurfaceView.Renderer {
    private static final String VERTEX =
        "#version 300 es\nuniform mat4 transform;out vec2 uv;" +
        "void main(){vec2 t=vec2((gl_VertexID<<1)&2,gl_VertexID&2);" +
        "gl_Position=vec4(2.*t-1.,0.,1.);uv=(transform*vec4(t,0.,1.)).xy;}";
    private static final String FRAGMENT =
        "#version 300 es\n#extension GL_OES_EGL_image_external_essl3 : require\n" +
        "precision highp float;precision highp int;uniform samplerExternalOES desktop;" +
        "uniform highp usampler2D sprite;uniform vec2 viewSize,scale,origin;" +
        "uniform ivec2 size;uniform int kind;in vec2 uv;out vec4 color;" +
        "void main(){vec3 bg=texture(desktop,uv).rgb;" +
        "ivec2 p=ivec2(floor((vec2(gl_FragCoord.x,viewSize.y-gl_FragCoord.y)-origin)/scale));" +
        "if(kind==0||any(lessThan(p,ivec2(0)))||any(greaterThanEqual(p,size))){color=vec4(bg,1.);return;}" +
        "uvec4 s=texelFetch(sprite,p,0);uvec3 rgb=uvec3(round(clamp(bg,0.,1.)*255.));" +
        "if(kind==1)rgb=(rgb&s.rrr)^s.ggg;else if(kind==4)rgb=s.a==255u?(rgb^s.rgb):s.rgb;" +
        "else{color=vec4(mix(bg,vec3(s.rgb)/255.,float(s.a)/255.),1.);return;}" +
        "color=vec4(vec3(rgb)/255.,1.);}";
    private static final class Pointer {
        final OfficeCursor shape;
        final int x, y;
        final boolean visible;
        Pointer(OfficeCursor s,int x,int y,boolean visible) { this.shape=s;this.x=x;this.y=y;this.visible=visible; }
    }

    private final OfficeDisplaySurface.Listener listener;
    private final AtomicBoolean newFrame = new AtomicBoolean();
    private final float[] transform = new float[16];
    private final int[] textures = new int[2];
    private volatile Pointer pointer;
    private volatile int videoWidth=1, videoHeight=1;
    private volatile Surface surface;
    private SurfaceTexture input;
    private OfficeCursor uploaded;
    private boolean haveFrame;
    private int program, width=1, height=1;
    private int matrixLoc, viewLoc, scaleLoc, originLoc, sizeLoc, kindLoc;

    OfficeGpuSurface(Context context, OfficeDisplaySurface.Listener listener) {
        super(context);
        this.listener=listener;
        setEGLContextClientVersion(3);
        setRenderer(this);
        setRenderMode(RENDERMODE_WHEN_DIRTY);
    }
    void videoSize(int w,int h) { videoWidth=w;videoHeight=h;requestRender(); }
    void pointer(OfficeCursor s,int x,int y,boolean visible) {
        pointer=new Pointer(s,x,y,visible);requestRender();
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        listener.lost();
        queueEvent(this::releaseInput);
        super.surfaceDestroyed(holder);
    }
    private void releaseInput() {
        Surface old=surface;surface=null;
        if (old!=null) old.release();
        if (input!=null) {input.setOnFrameAvailableListener(null);input.release();input=null;}
        haveFrame=false;newFrame.set(false);
    }
    private static int compile(int kind,String source) {
        int shader=glCreateShader(kind);glShaderSource(shader,source);glCompileShader(shader);
        int[] status=new int[1];glGetShaderiv(shader,GL_COMPILE_STATUS,status,0);
        if(status[0]==0){String reason=glGetShaderInfoLog(shader);glDeleteShader(shader);throw new IllegalStateException(reason);}
        return shader;
    }
    @Override public void onSurfaceCreated(GL10 gl,EGLConfig config) {
        try { createProgram(); }
        catch (RuntimeException e) { program=0;post(()->listener.failed(e.getMessage())); }
    }
    private void createProgram() {
        releaseInput();uploaded=null;
        int vs=compile(GL_VERTEX_SHADER,VERTEX), ps=compile(GL_FRAGMENT_SHADER,FRAGMENT);
        program=glCreateProgram();glAttachShader(program,vs);glAttachShader(program,ps);glLinkProgram(program);
        glDeleteShader(vs);glDeleteShader(ps);
        int[] status=new int[1];glGetProgramiv(program,GL_LINK_STATUS,status,0);
        if(status[0]==0)throw new IllegalStateException(glGetProgramInfoLog(program));
        glUseProgram(program);
        glUniform1i(glGetUniformLocation(program,"desktop"),0);
        glUniform1i(glGetUniformLocation(program,"sprite"),1);
        matrixLoc=glGetUniformLocation(program,"transform");viewLoc=glGetUniformLocation(program,"viewSize");
        scaleLoc=glGetUniformLocation(program,"scale");originLoc=glGetUniformLocation(program,"origin");
        sizeLoc=glGetUniformLocation(program,"size");kindLoc=glGetUniformLocation(program,"kind");
        glGenTextures(2,textures,0);
        glActiveTexture(GL_TEXTURE1);glBindTexture(GL_TEXTURE_2D,textures[1]);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,GL_NEAREST);
        glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA8UI,1,1,0,GL_RGBA_INTEGER,GL_UNSIGNED_BYTE,null);
        glActiveTexture(GL_TEXTURE0);glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES,textures[0]);
    }
    @Override public void onSurfaceChanged(GL10 gl,int w,int h) {
        if(program==0)return;
        width=w;height=h;glViewport(0,0,w,h);
        if(input==null){
            input=new SurfaceTexture(textures[0]);
            input.setOnFrameAvailableListener(frame->{newFrame.set(true);requestRender();});
            Surface fresh=new Surface(input);surface=fresh;
            post(()->{if(surface==fresh && fresh.isValid())listener.available(fresh);});
        }
    }
    @Override public void onDrawFrame(GL10 gl) {
        if(input==null)return;
        if(newFrame.getAndSet(false)){input.updateTexImage();input.getTransformMatrix(transform);haveFrame=true;}
        if(!haveFrame){glClearColor(0,0,0,1);glClear(GL_COLOR_BUFFER_BIT);return;}
        glUseProgram(program);glUniformMatrix4fv(matrixLoc,1,false,transform,0);
        Pointer p=pointer;
        OfficeCursor s=p!=null && p.visible?p.shape:null;
        glUniform1i(kindLoc,s==null?0:s.kind);
        if(s!=null){
            if(uploaded!=s){
                glActiveTexture(GL_TEXTURE1);glBindTexture(GL_TEXTURE_2D,textures[1]);
                glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA8UI,s.width,s.height,0,GL_RGBA_INTEGER,GL_UNSIGNED_BYTE,s.rgba);
                uploaded=s;
            }
            float sx=(float)width/videoWidth,sy=(float)height/videoHeight;
            glUniform2f(scaleLoc,sx,sy);glUniform2f(viewLoc,width,height);glUniform2i(sizeLoc,s.width,s.height);
            glUniform2f(originLoc,p.x/65535f*(width-1)-s.hotspotX*sx,p.y/65535f*(height-1)-s.hotspotY*sy);
        }
        glActiveTexture(GL_TEXTURE0);glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES,textures[0]);
        glDrawArrays(GL_TRIANGLES,0,3);
    }
}
