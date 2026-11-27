package io.capyio.camera.lab;

import android.graphics.SurfaceTexture;
import android.opengl.*;
import android.os.Handler;
import android.os.HandlerThread;
import android.view.Surface;
import java.util.concurrent.FutureTask;
import java.util.concurrent.ExecutionException;
import static android.opengl.EGL14.*;
import static android.opengl.GLES30.*;

/** One encoder window for the lifetime of the Route. Camera devices can rebind
 * to its input without recreating the encoder or changing its output geometry. */
final class CameraFrameNormalizer implements AutoCloseable {
    private final HandlerThread thread = new HandlerThread("CapyIO-Camera-Compositor");
    private final Handler handler;
    private final int width, height;
    private EGLDisplay display = EGL_NO_DISPLAY;
    private EGLContext context = EGL_NO_CONTEXT;
    private EGLSurface window = EGL_NO_SURFACE;
    private SurfaceTexture texture;
    private Surface input;
    private int program, matrix, rotation, mirror, scale;
    private final float[] transform = new float[16];
    private volatile int sensor, turn;
    private volatile boolean mirrored;
    private long lastTimestamp;
    private volatile boolean closed;

    CameraFrameNormalizer(Surface encoder, int width, int height, int sensor) {
        this.width = width;
        this.height = height;
        this.sensor = sensor;
        thread.start();
        handler = new Handler(thread.getLooper());
        FutureTask<Void> setup = new FutureTask<>(() -> { initialize(encoder); return null; });
        handler.post(setup);
        try { setup.get(); }
        catch (ExecutionException failure) { close(); throw new IllegalStateException("Camera compositor", failure.getCause()); }
        catch (InterruptedException interrupted) { close(); Thread.currentThread().interrupt(); throw new IllegalStateException(interrupted); }
    }

    Surface input() { return input; }
    void setCaptureSize(int width, int height) { texture.setDefaultBufferSize(width, height); }
    void setOrientation(int degrees) { sensor = degrees; }
    void rotate(int degrees) { turn = degrees; }
    void mirror(boolean enabled) { mirrored = enabled; }

    private void initialize(Surface encoder) {
        display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
        int[] count = new int[1];
        EGLConfig[] config = new EGLConfig[1];
        if (!eglInitialize(display, count, 0, count, 0) || !eglChooseConfig(display, new int[]{
                EGL_RENDERABLE_TYPE, 0x40, EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RED_SIZE, 8,
                EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, 0x3142, 1, EGL_NONE
            }, 0, config, 0, 1, count, 0) || count[0] == 0) throw new IllegalStateException("No recordable EGL configuration");
        context = eglCreateContext(display, config[0], EGL_NO_CONTEXT, new int[]{EGL_CONTEXT_CLIENT_VERSION,3,EGL_NONE},0);
        window = eglCreateWindowSurface(display, config[0], encoder, new int[]{EGL_NONE},0);
        if (!eglMakeCurrent(display,window,window,context)) throw new IllegalStateException("Encoder EGL surface unavailable");
        int vertex = shader(GL_VERTEX_SHADER, "#version 300 es\nuniform mat4 m; uniform vec2 cs,fit; uniform float flip; out vec2 uv;"
            +"void main(){vec2 t=vec2(gl_VertexID&1,gl_VertexID>>1);vec2 p=2.*t-1.;"
            +"vec2 q=vec2(cs.x*p.x+cs.y*p.y,-cs.y*p.x+cs.x*p.y)*fit;"
            +"gl_Position=vec4(q.x*flip,q.y,0.,1.);uv=(m*vec4(t,0.,1.)).xy;}");
        int fragment = shader(GL_FRAGMENT_SHADER, "#version 300 es\n#extension GL_OES_EGL_image_external_essl3 : require\n"
            +"precision mediump float; uniform samplerExternalOES cam; in vec2 uv; out vec4 color;"
            +"void main(){if(any(lessThan(uv,vec2(0.)))||any(greaterThan(uv,vec2(1.))))discard;color=texture(cam,uv);}");
        program=glCreateProgram(); glAttachShader(program,vertex); glAttachShader(program,fragment);
        glLinkProgram(program); glDeleteShader(vertex); glDeleteShader(fragment);
        glGetProgramiv(program,GL_LINK_STATUS,count,0);
        if (count[0]==0) throw new IllegalStateException("Camera compositor program rejected");
        glUseProgram(program);
        matrix=glGetUniformLocation(program,"m"); rotation=glGetUniformLocation(program,"cs");
        mirror=glGetUniformLocation(program,"flip"); scale=glGetUniformLocation(program,"fit");
        int[] names=new int[1]; glGenTextures(1,names,0);
        int target=GLES11Ext.GL_TEXTURE_EXTERNAL_OES;
        glBindTexture(target,names[0]); glTexParameteri(target,GL_TEXTURE_MIN_FILTER,GL_LINEAR);
        glTexParameteri(target,GL_TEXTURE_MAG_FILTER,GL_LINEAR);
        glTexParameteri(target,GL_TEXTURE_WRAP_S,GL_CLAMP_TO_EDGE); glTexParameteri(target,GL_TEXTURE_WRAP_T,GL_CLAMP_TO_EDGE);
        texture=new SurfaceTexture(names[0]); texture.setDefaultBufferSize(width,height);
        input=new Surface(texture);
        texture.setOnFrameAvailableListener(ignored -> render(), handler);
    }

    private static int shader(int kind,String source) {
        int shader=glCreateShader(kind);
        glShaderSource(shader,source); glCompileShader(shader);
        int[] compiled=new int[1]; glGetShaderiv(shader,GL_COMPILE_STATUS,compiled,0);
        if (compiled[0]==0) throw new IllegalStateException("Camera compositor shader rejected");
        return shader;
    }

    private void render() {
        if (closed) return;
        texture.updateTexImage(); texture.getTransformMatrix(transform);
        int angle=(sensor+turn)%360;
        double radians=Math.toRadians(angle);
        glViewport(0,0,width,height); glClearColor(0,0,0,1); glClear(GL_COLOR_BUFFER_BIT);
        glUniformMatrix4fv(matrix,1,false,transform,0);
        glUniform2f(rotation,(float)Math.cos(radians),(float)Math.sin(radians));
        glUniform2f(scale,angle%180==0?1f:(float)height*height/(width*width),1f);
        glUniform1f(mirror,mirrored?-1f:1f);
        glDrawArrays(GL_TRIANGLE_STRIP,0,4);
        lastTimestamp=Math.max(lastTimestamp+1,texture.getTimestamp());
        EGLExt.eglPresentationTimeANDROID(display,window,lastTimestamp);
        eglSwapBuffers(display,window);
    }

    @Override public void close() {
        closed=true;
        handler.post(() -> {
            if(input!=null) input.release();
            if(texture!=null) texture.release();
            if(display!=EGL_NO_DISPLAY) {
                eglMakeCurrent(display,EGL_NO_SURFACE,EGL_NO_SURFACE,EGL_NO_CONTEXT);
                if(window!=EGL_NO_SURFACE) eglDestroySurface(display,window);
                if(context!=EGL_NO_CONTEXT) eglDestroyContext(display,context);
                eglReleaseThread(); eglTerminate(display);
            }
            thread.quitSafely();
        });
    }
}
