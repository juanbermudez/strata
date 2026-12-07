pub const FLAT: &str = r#"
struct Pose {r0:vec4f,r1:vec4f,r2:vec4f,meta0:vec4f,meta1:vec4f}
@group(0) @binding(0) var<uniform> camera:mat4x4f;
@group(2) @binding(0) var<storage,read> poses:array<Pose>;
@vertex fn vs(@location(0) position:vec3f,@builtin(instance_index) index:u32)->@builtin(position) vec4f{
 let p=vec4f(position,1.0);let m=poses[index];
 return camera*vec4f(dot(m.r0,p),dot(m.r1,p),dot(m.r2,p),1.0);
}
@fragment fn fs()->@location(0) vec4f{return vec4f(0.85,0.25,0.06,1.0);}
"#;
